// What instrumented C# calls, and what tells one test's work from another's.
//
// A probe is one byte set in the array of the test that runs it. Which test
// that is follows the flow of execution (AsyncLocal), so tests that run at the
// same time, and work a test starts on other threads, keep their own.
//
// The library is compiled against the few types of .NET Standard 2.0 it uses
// (Netstandard.cs), so that one build of it serves every framework a project
// is built for.

using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.CompilerServices;
using System.Text;
using System.Threading;

[assembly: System.Reflection.AssemblyVersion("1.0.0.0")]

namespace Supercov
{
    /// <summary>Whose probes the code on one flow sets.</summary>
    public sealed class Holder
    {
        internal byte[] Hits;
        /// <summary>What the group did outside its tests; null for a test with a flow of its own.</summary>
        internal byte[] Group;
        /// <summary>What the group is called; null for work that is no group's.</summary>
        public string Name;
        /// <summary>How many tests run on this flow now.</summary>
        internal int Running;
        /// <summary>Whether two of them ran at once: neither has its own probes then.</summary>
        internal bool Mixed;
    }

    public static class S
    {
        /// <summary>Where this process writes what it measured; null where nobody asked.</summary>
        static readonly string Folder = Environment.GetEnvironmentVariable("SUPERCOV_CSHARP_RUN");
        /// <summary>Who is told of each test instead, in a process that runs the tests with mutants in the code.</summary>
        public static Action<string[], int, double, long, int[]> Sink;
        static readonly int Size = Probes();
        static readonly Holder Outside = Watched();
        static readonly AsyncLocal<Holder> Flow = new AsyncLocal<Holder>(Changed);
        static readonly object Gate = new object();
        /// <summary>The probes of tests and groups that are over: work one left running may still set some, for as long as it has them.</summary>
        static readonly List<WeakReference> Over = new List<WeakReference>();
        static readonly ConditionalWeakTable<byte[], Left> Kept = new ConditionalWeakTable<byte[], Left>();
        static FileStream file;

        [ThreadStatic] static Holder here;

        /// <summary>
        /// How many probes the project has. An assembly built while this process runs can have more than it knew of, so there is
        /// room to spare; where nobody measures, the array is only there for instrumented code to write to.
        /// </summary>
        static int Probes()
        {
            int mutants;
            if (int.TryParse(Environment.GetEnvironmentVariable("SUPERCOV_CSHARP_MUTANTS"), out mutants)) return mutants + 1;
            var copy = Environment.GetEnvironmentVariable("SUPERCOV_CSHARP_COPY");
            if (Folder != null && copy != null)
            {
                try
                {
                    int known;
                    if (int.TryParse(File.ReadAllText(Path.Combine(copy, ".supercov", "csharp", "probes")), out known)) return known + 4096;
                }
                catch (IOException) { }
            }
            return 1 << 24;
        }

        /// <summary>What a process does outside every test is written as it ends.</summary>
        static Holder Watched()
        {
            if (Folder != null) AppDomain.CurrentDomain.ProcessExit += Exit;
            return new Holder { Hits = new byte[Size] };
        }

        static void Exit(object sender, EventArgs args) { Finish(); }

        static void Changed(AsyncLocalValueChangedArgs<Holder> change) { here = change.CurrentValue; }

        static byte[] Fresh() { return Folder == null && Sink == null ? Outside.Hits : new byte[Size]; }

        // ---- probes

        /// <summary>The probes of the running test, looked up once for each call of a function.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static byte[] A() { return (here ?? Outside).Hits; }

        /// <summary>A probe in a condition.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static bool P(int id, byte[] own) { own[id] = 1; return true; }

        /// <summary>A probe before a value: `V(K(id, own), value)`.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static int K(int id, byte[] own) { own[id] = 1; return 0; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static T V<T>(int probe, T value) { return value; }

        /// <summary>Whether a value is null: the first probe where it is, the one after it where it is not.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static T N<T>(int id, T value, byte[] own) { own[value == null ? id : id + 1] = 1; return value; }

        // `a ??= b` as `W(id, Z(out ran), a ??= V(Y(id, out ran, own), b), ran, own)`: whether it assigned.

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static int Z(out bool ran) { ran = false; return 0; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static int Y(int id, out bool ran, byte[] own) { ran = true; own[id] = 1; return 0; }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static T W<T>(int id, int started, T value, bool ran, byte[] own) { if (!ran) own[id + 1] = 1; return value; }

        // ---- mutants: each is behind `M(its number)`, and one is active, or none, or all are noted as they are reached

        /// <summary>The number of the active mutant, 0 for none, or -1 to note each that is reached as a probe is.</summary>
        public static int Active;
        /// <summary>How often loops may turn in one test, and how often they still may in this one.</summary>
        public static long Limit = long.MaxValue;
        static long turns = long.MaxValue;
        /// <summary>Whether a test ran out of turns.</summary>
        public static bool Spent;

        /// <summary>Above zero, a type is being set up on this thread.</summary>
        [ThreadStatic] static int once;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static bool M(int id)
        {
            var active = Active;
            return active >= 0 ? active == id : Note(id);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        static bool Note(int id)
        {
            // What sets a type up runs once, for whichever test comes first, and is every test's.
            if (once > 0) Outside.Hits[id] = 1;
            (here ?? Outside).Hits[id] = 1;
            return false;
        }

        /// <summary>Each turn of a loop: a mutant may have made it endless.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static void L() { if (--turns < 0) Stop(); }

        [MethodImpl(MethodImplOptions.NoInlining)]
        static void Stop()
        {
            Spent = true;
            throw new TurnsSpent();
        }

        /// <summary>Each call of a function: one that never ends fails its test, and not the process.</summary>
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public static void F() { RuntimeHelpers.EnsureSufficientExecutionStack(); }

        // What sets a type up: `Out(In(), value)`, or between `In()` and `Out()`.

        public static int In() { once++; return 0; }
        public static T Out<T>(int started, T value) { once--; return value; }
        public static void Out() { once--; }

        // ---- tests, as a framework's hook tells of them

        public const int Failed = 0;
        public const int Passed = 1;
        public const int Skipped = 2;

        /// <summary>A group of tests starts on this flow: what runs outside its tests is the group's own.</summary>
        public static void Open(string name)
        {
            var hits = Fresh();
            Flow.Value = new Holder { Hits = hits, Group = hits, Name = name };
        }

        /// <summary>
        /// One of the group's test cases starts, and has this flow to itself: others may run at the same time, and what its tests leave
        /// running is no work of the next one's.
        /// </summary>
        public static void Apart()
        {
            var group = Flow.Value;
            var hits = group == null ? Outside.Hits : group.Group ?? group.Hits;
            Flow.Value = new Holder { Hits = hits, Group = hits, Name = group == null ? "" : group.Name };
        }

        /// <summary>Writes what a group did outside its tests until now.</summary>
        public static void Close(string package, Holder group)
        {
            if (group == null || group.Group == null) return;
            if (group.Name == null) Write((byte)'O', new string[0], 0, 0, group.Group);
            else Write((byte)'G', new[] { package, group.Name }, 0, 0, group.Group);
        }

        /// <summary>
        /// A test starts. With a flow of its own (`own`), what it leaves running stays its own; without, its framework runs it on
        /// a flow the hook cannot reach, and that of its case or its group is told of it, as either runs one test at a time.
        /// </summary>
        public static void Begin(bool own)
        {
            var group = Flow.Value;
            // A new array for each: work a test left behind may still write to the one before.
            var hits = Fresh();
            turns = Limit;
            if (own || group == null) Flow.Value = new Holder { Hits = hits, Name = group == null ? "" : group.Name };
            else
            {
                if (++group.Running > 1) group.Mixed = true;
                group.Hits = hits;
            }
        }

        /// <summary>The test on this flow is over. `tags` has one on each line.</summary>
        public static void End(string package, string name, string type, string method, string runner, string tags, int status, double seconds)
        {
            var test = Flow.Value;
            if (test == null) return;
            var hits = test.Hits;
            var mixed = "";
            if (test.Group != null)
            {
                if (test.Mixed) mixed = "mixed";
                if (--test.Running == 0) { test.Hits = test.Group; test.Mixed = false; }
            }
            Write((byte)'T', new[] { package, test.Name, name, type, method, runner, tags, mixed }, (byte)status, seconds, hits);
        }

        /// <summary>What the flow the test was started on goes on with, once it is over.</summary>
        public static void Leave() { Flow.Value = null; }

        /// <summary>Whose probes this flow sets, for a hook that is told of what goes on in more than one flow.</summary>
        public static Holder On { get { return Flow.Value; } set { Flow.Value = value; } }

        /// <summary>Writes what ran outside every test until now.</summary>
        public static void Rest() { Write((byte)'O', new string[0], 0, 0, Outside.Hits); }

        /// <summary>The tests are over: a test host may be ended before it can end by itself.</summary>
        public static void Finish()
        {
            Rest();
            lock (Gate)
            {
                for (var i = 0; i < Over.Count; i++)
                {
                    var hits = Over[i].Target as byte[];
                    if (hits != null) Write((byte)'O', new string[0], 0, 0, hits);
                }
            }
        }

        /// <summary>Goes with an array of `Over`: once nobody else has it, what was set in it since its test was over is written.</summary>
        sealed class Left
        {
            readonly byte[] hits;
            public Left(byte[] hits) { this.hits = hits; }
            ~Left() { Write((byte)'O', new string[0], 0, 0, hits); }
        }

        static Left Keep(byte[] hits)
        {
            Over.Add(new WeakReference(hits, true));
            return new Left(hits);
        }

        // ---- evidence: a file for each process, a frame for each test, written at once as the test ends

        static void Write(byte kind, string[] names, byte status, double seconds, byte[] hits)
        {
            if (Sink != null) { Tell(kind, names, status, seconds, hits); return; }
            if (Folder == null) return;
            var id = Array.IndexOf(hits, (byte)1);
            if (id < 0 && kind != (byte)'T') return;
            var frame = new byte[1024];
            // The letter, then the length of the rest.
            var at = 5;
            foreach (var name in names)
            {
                var text = Encoding.UTF8.GetBytes(name ?? "");
                frame = Room(frame, at, 4 + text.Length);
                Number(frame, at, text.Length);
                Array.Copy(text, 0, frame, at + 4, text.Length);
                at += 4 + text.Length;
            }
            frame = Room(frame, at, 9);
            frame[at] = status;
            var micros = (long)(seconds * 1000000);
            Number(frame, at + 1, (int)micros);
            Number(frame, at + 5, (int)(micros >> 32));
            at += 9;
            var last = -1;
            for (; id >= 0; id = Array.IndexOf(hits, (byte)1, id + 1))
            {
                // Written once: what comes after it is another frame's.
                hits[id] = 0;
                frame = Room(frame, at, 5);
                var step = id - last - 1;
                last = id;
                for (; step > 127; step >>= 7) frame[at++] = (byte)(step | 128);
                frame[at++] = (byte)step;
            }
            frame[0] = kind;
            Number(frame, 1, at - 5);
            lock (Gate)
            {
                if (kind != (byte)'O') Kept.GetValue(hits, Keep);
                try
                {
                    if (file == null) file = new FileStream(Path.Combine(Folder, "evidence", Guid.NewGuid().ToString("N")), FileMode.CreateNew, FileAccess.Write, FileShare.Read, 1);
                    file.Write(frame, 0, at);
                    file.Flush();
                }
                catch (IOException error) { Console.Error.WriteLine("supercov: could not write what this process measured: " + error.Message); }
            }
        }

        static void Tell(byte kind, string[] names, byte status, double seconds, byte[] hits)
        {
            var sink = Sink;
            var spent = Limit - turns;
            var reached = new List<int>();
            for (var id = Array.IndexOf(hits, (byte)1); id >= 0; id = Array.IndexOf(hits, (byte)1, id + 1))
            {
                hits[id] = 0;
                reached.Add(id);
            }
            lock (Gate)
            {
                if (kind != (byte)'O') Kept.GetValue(hits, Keep);
                if (sink != null) sink(names, status, seconds, spent, reached.ToArray());
            }
        }

        static void Number(byte[] into, int at, int number)
        {
            for (var i = 0; i < 4; i++) into[at + i] = (byte)(number >> (8 * i));
        }

        static byte[] Room(byte[] frame, int at, int more)
        {
            if (at + more <= frame.Length) return frame;
            var larger = new byte[2 * (at + more)];
            Array.Copy(frame, 0, larger, 0, at);
            return larger;
        }
    }

    /// <summary>What a loop that a mutant made endless is stopped with.</summary>
    public sealed class TurnsSpent : Exception
    {
        public TurnsSpent() : base("SUPERCOV_MUTANT_TIMEOUT: a loop turned far more often than without the mutant") { }
    }
}

/// <summary>
/// For the links of `a?.b?.c` after the first, which are no expressions of their own: `a?.b.__supercov(id, own)?.c`. In no
/// namespace, so that it is found from every one.
/// </summary>
public static class SupercovChain
{
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static T __supercov<T>(this T value, int id, byte[] own) { return Supercov.S.N(id, value, own); }
}
