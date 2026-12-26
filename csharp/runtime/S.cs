using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Runtime.CompilerServices;
using System.Text;
using System.Threading;

namespace Supercov
{
    /// <summary>Where the probes of the test running on this flow are stored.</summary>
    public sealed class Holder
    {
        public byte[] Hits;
        public byte[] Group;
        public string Name;
        public bool Own;
        public long Turns;
    }

    /// <summary>What the rewritten sources call.</summary>
    public static class S
    {
        static readonly int Size = Number("SUPERCOV_PROBES", 1 << 20);
        static readonly Holder Outside = new Holder { Hits = new byte[Size] };
        static readonly AsyncLocal<Holder> Flow = new AsyncLocal<Holder>(Changed);
        static readonly Stack<byte[]> Free = new Stack<byte[]>();
        static readonly object Gate = new object();
        static StreamWriter file;

        [ThreadStatic] static Holder here;

        /// <summary>Receives a finished test instead of the evidence file.</summary>
        public static Action<string[], bool, double, long, int[]> Sink;

        static int Number(string name, int otherwise)
        {
            return int.TryParse(Environment.GetEnvironmentVariable(name), out var n) && n > 0 ? n + 2 : otherwise;
        }

        static void Changed(AsyncLocalValueChangedArgs<Holder> change) { here = change.CurrentValue; }

        // ---- coverage

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static void H(int id) { (here ?? Outside).Hits[id] = 1; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static bool P(int id) { (here ?? Outside).Hits[id] = 1; return true; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static int K(int id) { (here ?? Outside).Hits[id] = 1; return 0; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static T V<T>(int _, T value) { return value; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static T N<T>(int id, T value) { (here ?? Outside).Hits[value == null ? id : id + 1] = 1; return value; }

        // ---- mutants: one is active, or all are recorded

        public const int None = 0;
        public const int Record = -1;

        /// <summary>The active mutant, None, or Record.</summary>
        public static int Active;
        /// <summary>Loop turns left before the test is stopped, and how many each test gets.</summary>
        public static long Turns = long.MaxValue;
        public static long Limit = long.MaxValue;
        public static bool Stop;

        [ThreadStatic] static int statics;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static bool On(int id)
        {
            var active = Active;
            return active >= 0 ? active == id : Mark(id);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        static bool Mark(int id)
        {
            // Code reached while a type is set up runs once, for whichever test comes first.
            if (statics > 0) Outside.Hits[id] = 1;
            (here ?? Outside).Hits[id] = 1;
            return false;
        }

        /// <summary>Called at the start of every loop body.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static void L() { if (--Turns < 0) Spent(); }

        [MethodImpl(MethodImplOptions.NoInlining)]
        static void Spent() { Stop = true; throw new TurnsSpent(); }

        /// <summary>Called at the start of every method: a runaway recursion fails the test, not the process.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static void F() { RuntimeHelpers.EnsureSufficientExecutionStack(); }

        public static int Enter() { statics++; return 0; }
        public static T Leave<T>(int _, T value) { statics--; return value; }
        public static void Leave() { statics--; }

        // ---- tests

        /// <summary>A group of tests starts on this flow; what runs outside its tests counts for all of them.</summary>
        public static void Open(string name)
        {
            var hits = Rent();
            Flow.Value = new Holder { Hits = hits, Group = hits, Name = name };
        }

        /// <summary>A test starts. With its own flow, work it leaves behind stays its own.</summary>
        public static void Begin(bool own)
        {
            var group = Flow.Value;
            if (own || group == null)
                Flow.Value = new Holder { Hits = Rent(), Name = group == null ? "" : group.Name, Own = true };
            else
                group.Hits = Rent();
            here = Flow.Value;
            here.Turns = Turns = Limit;
        }

        public static void End(string type, string method, string display, bool passed, double seconds)
        {
            var test = Flow.Value;
            if (test == null) return;
            var hits = test.Hits;
            if (!test.Own) test.Hits = test.Group;
            Write(new[] { "test", test.Name, type, method, display }, passed, seconds, test.Turns - Turns, hits);
        }

        public static void Close()
        {
            var group = Flow.Value;
            if (group != null && group.Group != null) Write(new[] { "group", group.Name, "", "", "" }, true, 0, 0, group.Group);
        }

        /// <summary>The run is over: write what belongs to no test.</summary>
        public static void Finish()
        {
            Write(new[] { "outside", "", "", "", "" }, true, 0, 0, Outside.Hits);
            lock (Gate) { if (file != null) file.Flush(); }
        }

        static byte[] Rent()
        {
            lock (Free) { if (Free.Count > 0) return Free.Pop(); }
            return new byte[Size];
        }

        static void Write(string[] names, bool passed, double seconds, long turns, byte[] hits)
        {
            var ids = new List<int>();
            for (var i = Array.IndexOf(hits, (byte)1); i >= 0; i = Array.IndexOf(hits, (byte)1, i + 1))
            {
                ids.Add(i);
                hits[i] = 0;
            }
            if (hits != Outside.Hits) lock (Free) Free.Push(hits);
            var sink = Sink;
            if (sink != null) { lock (Gate) sink(names, passed, seconds, turns, ids.ToArray()); return; }
            var line = new StringBuilder();
            foreach (var name in names) line.Append(Escape(name)).Append('\t');
            line.Append(passed ? '1' : '0').Append('\t').Append(seconds.ToString("0.000000", CultureInfo.InvariantCulture)).Append('\t');
            var last = 0;
            foreach (var id in ids) { line.Append(id - last).Append(' '); last = id; }
            lock (Gate)
            {
                if (file == null)
                {
                    var directory = Environment.GetEnvironmentVariable("SUPERCOV_EVIDENCE");
                    if (string.IsNullOrEmpty(directory)) return;
                    Directory.CreateDirectory(directory);
                    file = new StreamWriter(Path.Combine(directory, Guid.NewGuid().ToString("N") + ".tsv"));
                }
                file.WriteLine(line.ToString());
            }
        }

        static string Escape(string s)
        {
            return (s ?? "").Replace("\\", "\\\\").Replace("\t", "\\t").Replace("\n", "\\n").Replace("\r", "\\r");
        }
    }

    public sealed class TurnsSpent : Exception
    {
        public TurnsSpent() : base("Supercov stopped a loop that did not end") { }
    }
}
