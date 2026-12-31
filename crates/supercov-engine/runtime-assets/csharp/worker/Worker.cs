// Runs a project's tests with one mutant after another, in one process.
//
//   dotnet exec … supercov-worker.dll <the tests> <a library with mutants>...
//
// A command on each line of the standard input, an answer on each line of the
// standard output, both JSON. The driver (`csharp_strong.rs`) knows which
// tests a mutant needs, and starts as many of these as run at once.
//
// The tests and the code they test are loaded again for a mutant that needs
// them as they were before anything ran: into a context of their own
// (AssemblyLoadContext), so that what they keep in static fields starts anew.
// Most mutants do not need that. Each is first tried in a copy that others
// were tried in, whose code is compiled already, and only a kill that is
// certain counts there: the test fails alone with the mutant, and passes
// without it. A mutant counts as survived only in a copy of its own.
//
// It is compiled against the framework the project is built for, by the
// compiler of the SDK: C# 12.

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;
using System.Runtime.CompilerServices;
using System.Runtime.Loader;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;

namespace Supercov.Worker;

/// <summary>A test case: which framework runs it, what that finds it by, its class, its method and its name.</summary>
sealed record Case(int Runner, string Key, string Type, string Method, string Name);

/// <summary>A test that failed, and why.</summary>
sealed record Failure(string Type, string Method, string Name, string Why);

static class Program
{
    static string tests = "", home = "";
    static Stream reply = null!;

    static void Main(string[] arguments)
    {
        reply = Console.OpenStandardOutput();
        var input = new StreamReader(Console.OpenStandardInput());
        // Tests may print, and read: the answers stay readable.
        Console.SetOut(TextWriter.Null);
        Console.SetError(TextWriter.Null);
        Console.SetIn(TextReader.Null);
        tests = Path.GetFullPath(arguments[0]);
        home = Directory.GetCurrentDirectory();
        string[] own = [.. arguments.Skip(1), Path.GetFileNameWithoutExtension(tests), "Supercov.Runtime"];
        Own.Find(tests, own, everything: false);
        while (input.ReadLine() is { } line)
        {
            using var command = JsonDocument.Parse(line);
            var asked = command.RootElement;
            switch (asked.GetProperty("do").GetString())
            {
                case "record": Recording.Run(tests, asked.GetProperty("to").GetString()!, asked.GetProperty("opposite").GetBoolean()); break;
                case "ready":
                    cases = Recording.Read(asked.GetProperty("cases").GetString()!);
                    frames = cases.Select(one => one.Type).Distinct().Select(type => (type, " at " + type + ".")).ToArray();
                    foreach (var (one, seconds) in cases.Zip(Numbers(asked, "seconds", n => n.GetDouble())))
                        foreach (var name in new[] { one.Name, Method(one.Type, one.Method) }) Usual[name] = Math.Max(Usual.GetValueOrDefault(name), seconds);
                    // A process for a single mutant has no use for a second copy.
                    var twice = asked.GetProperty("single").GetBoolean() || IsSetUpTwice();
                    if (!twice) Own.Find(tests, own, everything: true);
                    Answer(new { twice });
                    break;
                case "run": Try(asked); break;
            }
        }
    }

    /// <summary>Seconds of processor time this process has taken.</summary>
    static double Processor { get { using var own = Process.GetCurrentProcess(); return own.TotalProcessorTime.TotalSeconds; } }

    static List<T> Numbers<T>(JsonElement asked, string name, Func<JsonElement, T> read) => asked.GetProperty(name).EnumerateArray().Select(read).ToList();

    public static void Answer(object value)
    {
        lock (reply)
        {
            Volatile.Write(ref until, long.MaxValue);
            Line(value);
        }
    }

    static void Line(object value)
    {
        reply.Write(JsonSerializer.SerializeToUtf8Bytes(value));
        reply.WriteByte((byte)'\n');
        reply.Flush();
    }

    public static string Method(string type, string method) => type + "." + method;

    // ---- a test that takes far longer than it did

    /// <summary>Seconds that each test took without a mutant, by its name, and by its class and method.</summary>
    static readonly Dictionary<string, double> Usual = [];
    static long until = long.MaxValue;
    static string running = "";
    static Thread? watch;

    /// <summary>What runs from now on has this long.</summary>
    static void Allow(double seconds, string what)
    {
        running = what;
        Volatile.Write(ref until, Stopwatch.GetTimestamp() + (long)(seconds * Stopwatch.Frequency));
        if (watch != null) return;
        watch = new Thread(Watch) { IsBackground = true, Priority = ThreadPriority.Highest };
        watch.Start();
    }

    /// <summary>A thread that hangs cannot be ended, so the process is.</summary>
    static void Watch()
    {
        while (true)
        {
            Thread.Sleep(50);
            if (Stopwatch.GetTimestamp() < Volatile.Read(ref until)) continue;
            lock (reply)
            {
                if (Stopwatch.GetTimestamp() < Volatile.Read(ref until)) continue;
                Line(new { hangs = running });
                Process.GetCurrentProcess().Kill();
            }
        }
    }

    /// <summary>Whether the tests can be set up a second time in one process: a library that keeps something for the whole of it may refuse.</summary>
    static bool IsSetUpTwice()
    {
        Allow(60, "");
        try
        {
            for (var i = 0; i < 2; i++) (warm = new Copy(tests)).SetUp();
            return true;
        }
        catch (TypeInitializationException)
        {
            warm = null;
            return false;
        }
        finally { Volatile.Write(ref until, long.MaxValue); }
    }

    // ---- one mutant

    static List<Case> cases = [];
    static (string Type, string Prefix)[] frames = [];

    // A previous test can leave a callback installed. Repeating the test
    // in the same copy then repeats the failure, even when it would pass
    // with the mutant on its own. Confirm in a clean copy instead.
    static bool FromAnotherTest(Failure failure) =>
        frames.Any(frame => frame.Type != failure.Type && failure.Why.Contains(frame.Prefix, StringComparison.Ordinal));

    /// <summary>The copy that one mutant after another is tried in.</summary>
    static Copy? warm;

    /// <summary>How a mutant did against some tests: how many ran, which failed first, what went wrong outside them, and whether a loop was stopped.</summary>
    sealed record Outcome(int Ran, Failure? Killer, string? Error, bool Spent);

    /// <summary>A mutant, its tests, and where those are cut: a framework puts what it is given at once in an order of its own.</summary>
    sealed class Trial(int mutant, Case[] chosen, int[] cuts, long turns, HashSet<string> known, bool brief)
    {
        /// <summary>Runs tests in order until one fails, or all of them where `failing` wants each that does.</summary>
        public Outcome Attempt(Copy copy, bool active, Case[]? some = null, List<string>? failing = null)
        {
            var ran = 0;
            Failure? killer = null;
            string? error = null;
            var tests = some ?? chosen;
            Asserts.Listen();
            // What tests can change for the whole process is put back first.
            Directory.SetCurrentDirectory(home);
            copy.Spent = false;
            copy.Limit = active ? turns : long.MaxValue;
            copy.Active = active ? mutant : 0;
            Allow(15, "");
            try
            {
                var start = 0;
                foreach (var to in some == null ? [.. cuts, tests.Length] : new[] { tests.Length })
                {
                    if (killer != null && failing == null || copy.Spent) break;
                    copy.Run(tests[start..to], false, Each);
                    start = to;
                }
            }
            catch (Exception thrown) { error = thrown.ToString(); }
            copy.Active = 0;
            return new(ran, killer, error, copy.Spent);

            bool Each(string[] told)
            {
                var (type, method, name) = (told[0], told[1], told[2]);
                if (told[3] == "start")
                {
                    var usual = Usual.TryGetValue(name, out var took) || Usual.TryGetValue(Method(type, method), out took) ? took : 2;
                    Allow(brief ? 2 + 2 * usual : 3 + Math.Min(5 * usual, 5 + 2 * usual), name);
                    return true;
                }
                Allow(15, name);
                ran++;
                if (told[3] == "1" || known.Contains(name)) return true;
                killer ??= new(type, method, name, told[4]);
                failing?.Add(name);
                return failing != null;
            }
        }

        /// <summary>Whether the test by itself fails with the mutant and passes without it.</summary>
        public bool IsCertain(Func<Copy> copy, Failure killer)
        {
            var named = chosen.Where(one => one.Name == killer.Name).ToArray();
            if (named.Length == 0) named = chosen.Where(one => one.Type == killer.Type && one.Method == killer.Method).ToArray();
            return named.Length > 0 && Fails(Attempt(copy(), true, named), killer) && Attempt(copy(), false, named).Killer == null;
        }

        public static bool Fails(Outcome outcome, Failure killer) => outcome.Killer?.Name == killer.Name;
    }

    static void Try(JsonElement asked)
    {
        var trial = new Trial(
            asked.GetProperty("mutant").GetInt32(), [.. Numbers(asked, "cases", n => cases[n.GetInt32()])], [.. Numbers(asked, "cuts", n => n.GetInt32())],
            asked.GetProperty("turns").GetInt64(), Numbers(asked, "known", n => n.GetString()!).ToHashSet(),
            // A new process decides whether a test hangs, where this one was used before.
            asked.GetProperty("brief").GetBoolean());
        // Every test that fails without the mutant, where the one that failed with it does.
        List<string> failing = [];

        void Reply(Outcome outcome, string sure) => Answer(new
        {
            ran = outcome.Ran, killer = outcome.Killer?.Name, method = outcome.Killer is { } k ? Method(k.Type, k.Method) : null, why = outcome.Killer?.Why, spent = outcome.Spent, error = outcome.Error,
            sure, failing, memory = Environment.WorkingSet, processor = Processor,
        });

        if (!asked.GetProperty("fresh").GetBoolean())
        {
            warm ??= new Copy(tests);
            var quick = trial.Attempt(warm, true);
            if (quick.Spent || quick is { Error: null, Killer: { } killer }
                && !FromAnotherTest(killer) && trial.IsCertain(() => warm!, killer))
            {
                if (quick.Spent) warm = null;
                Reply(quick, "yes");
                return;
            }
            // Something that this mutant or an earlier one left behind: the next starts anew.
            if (quick.Error != null || quick.Killer != null) warm = null;
            if (asked.GetProperty("single").GetBoolean())
            {
                Answer(new { undecided = true, memory = Environment.WorkingSet, processor = Processor });
                return;
            }
        }

        var copy = new Copy(tests);
        var outcome = trial.Attempt(copy, true);
        if (outcome.Killer is not { } killed || outcome.Spent) { Reply(outcome, "yes"); return; }
        // What the mutant changed while a type was set up stays in the copy, and sometimes the tests before it matter.
        if ((!FromAnotherTest(killed) && trial.IsCertain(() => copy, killed))
            || trial.IsCertain(() => new Copy(tests), killed)) { Reply(outcome, "yes"); return; }
        if (!Trial.Fails(trial.Attempt(new Copy(tests), true), killed)) { Reply(outcome, "no"); return; }
        trial.Attempt(new Copy(tests), false, null, failing);
        Reply(outcome, failing.Contains(killed.Name) ? "no" : "yes");
    }
}

/// <summary>A failed `Debug.Assert` fails its test, as it does under any test host, and does not end the process.</summary>
sealed class Asserts : TraceListener
{
    static readonly Asserts listener = new();

    public static void Listen()
    {
        Trace.Listeners.Clear();
        Trace.Listeners.Add(listener);
    }

    /// <summary>A test may suppress assertions by clearing the process-wide listeners. Keep its choice until the next test starts.</summary>
    public static void Starting()
    {
        if (!Trace.Listeners.Contains(listener)) Trace.Listeners.Add(listener);
    }

    public override void Fail(string? message) => Fail(message, null);
    public override void Fail(string? message, string? detail) => throw new InvalidOperationException($"Debug.Assert: {message} {detail}");
    public override void Write(string? message) { }
    public override void WriteLine(string? message) { }
}

/// <summary>The libraries that every copy has its own of.</summary>
static class Own
{
    static readonly Dictionary<string, string> Paths = new(StringComparer.OrdinalIgnoreCase);

    public static string? Path(string? name) => name != null && Paths.TryGetValue(name, out var path) ? path : null;

    /// <summary>`names`, and whatever refers to one of them: it has to find that copy's. With `everything`, all but what the test framework uses itself.</summary>
    public static void Find(string tests, IEnumerable<string> names, bool everything)
    {
        var directory = System.IO.Path.GetDirectoryName(tests)!;
        var uses = new Dictionary<string, HashSet<string>>(StringComparer.OrdinalIgnoreCase);
        var own = names.ToHashSet(StringComparer.OrdinalIgnoreCase);
        static bool IsXunit(string name) => name.StartsWith("xunit", StringComparison.OrdinalIgnoreCase);
        foreach (var file in Directory.GetFiles(directory, "*.dll"))
        {
            try
            {
                using var program = new PEReader(File.OpenRead(file));
                if (!program.HasMetadata) continue;
                var tables = program.GetMetadataReader();
                if (!tables.IsAssembly) continue;
                var name = System.IO.Path.GetFileNameWithoutExtension(file);
                uses[name] = tables.AssemblyReferences.Select(r => tables.GetString(tables.GetAssemblyReference(r).Name)).ToHashSet(StringComparer.OrdinalIgnoreCase);
                // MSTest's runner keeps the first copy of the tests that it loads.
                if (name.Contains("MSTest", StringComparison.OrdinalIgnoreCase) && !name.Contains("TestFramework", StringComparison.OrdinalIgnoreCase)) own.Add(name);
                // What writes types as it runs (a library for mocks) ties them to the first copy it sees.
                if (!IsXunit(name) && tables.TypeReferences.Select(tables.GetTypeReference).Any(t =>
                    tables.StringComparer.Equals(t.Name, "ModuleBuilder") && tables.StringComparer.Equals(t.Namespace, "System.Reflection.Emit")))
                    own.Add(name);
            }
            catch (BadImageFormatException) { }
        }
        // A named in-memory database can hold rows of the previous copy's types.
        // Its service provider is cached in EF Core itself. Reloading just the
        // provider eventually fails with ManyServiceProvidersCreatedWarning.
        if (uses.ContainsKey("Microsoft.EntityFrameworkCore.InMemory")) own.Add("Microsoft.EntityFrameworkCore");
        if (everything)
        {
            var shared = uses.Keys.Where(IsXunit).ToHashSet(StringComparer.OrdinalIgnoreCase);
            for (var queue = new Queue<string>(shared); queue.TryDequeue(out var name);)
                foreach (var used in uses[name]) if (uses.ContainsKey(used) && shared.Add(used)) queue.Enqueue(used);
            own.UnionWith(uses.Keys.Where(name => !shared.Contains(name)));
        }
        for (var more = true; more;)
        {
            more = false;
            foreach (var (name, used) in uses) if (!own.Contains(name) && used.Overlaps(own)) more |= own.Add(name);
        }
        foreach (var name in own) if (uses.ContainsKey(name)) Paths[name] = System.IO.Path.Combine(directory, name + ".dll");
    }
}

/// <summary>The tests and the code they test, loaded anew.</summary>
sealed class Copy
{
    sealed class Context() : AssemblyLoadContext("supercov")
    {
        protected override Assembly? Load(AssemblyName name) => Own.Path(name.Name) is { } path ? LoadFromAssemblyPath(path) : null;
    }

    readonly Context context = new();
    readonly Assembly assembly;
    readonly FieldInfo active, limit, spent, sink;
    /// <summary>What runs the tests of each framework the project uses (`runtime/csharp/hooks/Run….cs`).</summary>
    readonly Type[] runners;

    public Copy(string tests)
    {
        assembly = context.LoadFromAssemblyPath(tests);
        var switches = context.LoadFromAssemblyPath(Own.Path("Supercov.Runtime")!).GetType("Supercov.S", true)!;
        (active, limit, spent, sink) = (switches.GetField("Active")!, switches.GetField("Limit")!, switches.GetField("Spent")!, switches.GetField("Sink")!);
        runners = [.. new[] { "RunXunit2", "RunXunit3", "RunNUnit", "RunMSTest" }.Select(name => assembly.GetType("SupercovHooks." + name)).OfType<Type>()];
    }

    /// <summary>Runs what an assembly does before anything of it is used.</summary>
    public void SetUp() { using (context.EnterContextualReflection()) RuntimeHelpers.RunModuleConstructor(assembly.ManifestModule.ModuleHandle); }

    /// <summary>The number of the active mutant, 0 for none, -1 to note all that are reached.</summary>
    public int Active { set => active.SetValue(null, value); }
    /// <summary>How often loops may turn in one test.</summary>
    public long Limit { set => limit.SetValue(null, value); }
    public bool Spent { get => (bool)spent.GetValue(null)!; set => spent.SetValue(null, value); }
    public Action<string[], int, double, long, int[]>? Sink { set => sink.SetValue(null, value); }
    /// <summary>From now on the tests run in the opposite order.</summary>
    public void TurnAround() { foreach (var runner in runners) runner.GetField("TurnAround")!.SetValue(null, true); }

    public List<Case> List()
    {
        using (context.EnterContextualReflection())
            return [.. runners.SelectMany((runner, at) => runner.GetMethod("List")!.CreateDelegate<Func<Assembly, string[][]>>()(assembly).Select(row => new Case(at, row[0], row[1], row[2], row[3])))];
    }

    public void Run(IReadOnlyCollection<Case> cases, bool parallel, Func<string[], bool> each)
    {
        var more = true;
        using (context.EnterContextualReflection())
            foreach (var of in cases.GroupBy(one => one.Runner))
                if (more) runners[of.Key].GetMethod("Run")!.CreateDelegate<Action<Assembly, string[], bool, Func<string[], bool>>>()(assembly, [.. of.Select(one => one.Key)], parallel, Report);

        bool Report(string[] told)
        {
            if (told[3] == "start") Asserts.Starting();
            return more = each(told);
        }
    }
}

/// <summary>What the tests do without a mutant: which each reaches, how long it takes, how often its loops turn.</summary>
static class Recording
{
    /// <summary>What one test, one group of tests, or work outside both reached.</summary>
    sealed record Row(string[] Names, double Seconds, long Turns, int[] Reached);

    /// <summary>The tests of the file that `Run` wrote.</summary>
    public static List<Case> Read(string path)
    {
        using var file = JsonDocument.Parse(File.ReadAllBytes(path));
        return file.RootElement.GetProperty("cases").Deserialize<List<Case>>()!;
    }

    /// <summary>
    /// Runs all tests, or all of them in the opposite order, and writes to `to`: `cases`; for each `seconds`, `turns` and what it
    /// reached (`reach`); the `groups` of tests (which, and what was reached for all of them); what was reached `outside` every
    /// test; and the names of those that `failed`.
    /// </summary>
    public static void Run(string tests, string to, bool opposite)
    {
        var copy = new Copy(tests);
        var cases = copy.List();
        var named = cases.Select((one, at) => (one, at)).ToLookup(c => c.one.Name, c => c.at);
        var methods = cases.Select((one, at) => (one, at)).ToLookup(c => Program.Method(c.one.Type, c.one.Method), c => c.at);
        var failed = new HashSet<string>();
        if (opposite) copy.TurnAround();
        var rows = All(copy, cases, failed);

        // [package, group, name, type, method, …] for a test, [package, group] for a group, [] for what is neither's.
        int[] Whose(Row row)
        {
            var name = row.Names[2];
            // The hooks number tests of one name.
            foreach (var known in new[] { name, Regex.Replace(name, @" \[\d+\]$", "") }) if (named.Contains(known)) return [.. named[known]];
            return [.. methods[Program.Method(row.Names[3], row.Names[4])]];
        }
        var reach = cases.Select(_ => new HashSet<int>()).ToArray();
        var (seconds, turns) = (new double[cases.Count], new long[cases.Count]);
        var groups = new Dictionary<string, (HashSet<int> Cases, HashSet<int> Reached)>();
        (HashSet<int> Cases, HashSet<int> Reached) Group(string? name) => groups.TryGetValue(name ?? "", out var group) ? group : groups[name ?? ""] = ([], []);
        foreach (var row in rows.Where(r => r.Names.Length > 0))
        {
            if (row.Names.Length == 2) { Group(row.Names[1]).Reached.UnionWith(row.Reached); continue; }
            foreach (var one in Whose(row))
            {
                Group(row.Names[1]).Cases.Add(one);
                reach[one].UnionWith(row.Reached);
                seconds[one] += row.Seconds;
                turns[one] = Math.Max(turns[one], row.Turns);
            }
        }
        File.WriteAllBytes(to, JsonSerializer.SerializeToUtf8Bytes(new
        {
            cases, seconds, turns, reach, groups = groups.Values.Select(g => new[] { g.Cases, g.Reached }),
            outside = rows.Where(r => r.Names.Length == 0).SelectMany(r => r.Reached).Distinct(), failed,
        }));
        Program.Answer(new { recorded = cases.Count });
    }

    static List<Row> All(Copy copy, List<Case> cases, HashSet<string> failed)
    {
        var rows = new List<Row>();
        copy.Sink = (names, status, seconds, turns, reached) => { lock (rows) rows.Add(new(names, seconds, turns, reached)); };
        copy.Active = -1;
        Asserts.Listen();
        copy.Run(cases, false, told =>
        {
            if (told[3] == "0") lock (failed) failed.Add(told[2]);
            return true;
        });
        copy.Active = 0;
        copy.Sink = null;
        lock (rows) return [.. rows];
    }
}
