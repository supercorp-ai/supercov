using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;

namespace Supercov.Compiler;

/// <summary>
/// A little of everything the compiler meets, compiled while the build is still finding out what there is to compile: the first
/// project then finds the compiler's code ready.
/// </summary>
static class Sample
{
    const string Text = """
        using System; using System.Collections.Generic; using System.Linq; using System.Threading.Tasks;
        namespace Warm;
        public enum Kind { One, Two }
        public record Point(int X, int Y = 2) { public int Sum => X + Y; }
        public interface IShape<T> where T : class { T? Find(string name); event EventHandler? Changed; }
        public abstract class Base { protected Base(string name) { Name = name ?? throw new ArgumentNullException(nameof(name)); } public string Name { get; set; } public abstract int Count { get; } }
        public class Shape<T> : Base, IShape<T> where T : class, new()
        {
            readonly Dictionary<string, List<T>> all = new(StringComparer.Ordinal);
            static readonly string[] Names = ["a", "b"];
            public event EventHandler? Changed;
            public Shape() : base("shape") { }
            public override int Count => all.Values.Sum(v => v.Count);
            public T? this[string key] => all.TryGetValue(key, out var found) && found.Count > 0 ? found[0] : null;
            public T? Find(string name) { foreach (var (key, value) in all) if (key == name || key.StartsWith(name, StringComparison.Ordinal) && value.Count != 0) return value.FirstOrDefault(); return null; }
            public void Add(string key, T item) { if (!all.TryGetValue(key, out var list)) { list = new List<T>(); all[key] = list; } list.Add(item); Changed?.Invoke(this, EventArgs.Empty); }
            public async Task<int> Run(IEnumerable<Point> points, Func<int, Task<int>>? next = null)
            {
                var total = 0;
                try { foreach (var p in points.Where(p => p.X > 0 && p.Y < 10).OrderBy(p => p.X).Select(p => p with { Y = p.Y + 1 })) { total += p.Sum; if (total > 100) break; } }
                catch (InvalidOperationException e) when (e.Message.Length > 3) { total = -1; }
                finally { total++; }
                for (var i = 0; i < 3; i++) { if (i == 1) continue; total -= i; }
                while (total > 50) total /= 2;
                do { total--; } while (total > 40);
                if (next != null) total = await next(total).ConfigureAwait(false);
                return total;
            }
            public static string Say(object? value, Kind kind) => value switch { null => "none", int n when n > 3 => $"big {n:0}", int n => $"{n}", string { Length: > 0 } s => s.Trim(), _ => kind == Kind.One ? "one" : "other" };
            public static int Pick(Kind kind) { switch (kind) { case Kind.One: return 1; case Kind.Two: return 2; default: throw new ArgumentOutOfRangeException(nameof(kind)); } }
            static int Local(int a) { int Twice(int b) => b * 2; var s = Names[0] ?? "x"; s ??= "y"; return checked(Twice(a) + s.Length); }
            public static IEnumerable<int> Many() { yield return Local(1); yield return Local(2); }
        }
        """;

    public static void Run(string home, string run)
    {
        try
        {
            var directory = Path.Combine(run, $"warm-{Environment.ProcessId}");
            Directory.CreateDirectory(Path.Combine(directory, ".supercov", "csharp"));
            File.WriteAllText(Path.Combine(directory, "Warm.cs"), Text);
            var framework = Path.GetDirectoryName(typeof(object).Assembly.Location)!;
            // The generators that come with .NET run in nearly every project.
            var packs = Path.GetFullPath(Path.Combine(framework, "..", "..", "..", "packs", "Microsoft.NETCore.App.Ref"));
            var pack = Directory.Exists(packs) ? Directory.GetDirectories(packs).Order().LastOrDefault() : null;
            var generators = pack == null ? null : Path.Combine(pack, "analyzers", "dotnet", "cs");
            var libraries = Directory.GetFiles(framework, "System*.dll").Append(Path.Combine(framework, "netstandard.dll")).Where(IsManaged);
            List<string> request =
            [
                directory, Path.Combine(directory, "Warm.csproj"), "warm", "", "", Path.Combine(directory, "obj", "supercov.json"),
                "/nologo", "/target:library", "/langversion:latest", "/nullable:enable", "/debug:portable", $"/out:{Path.Combine(directory, "obj", "Warm.dll")}",
                .. libraries.Select(f => $"/reference:{f}"), .. generators != null && Directory.Exists(generators) ? Directory.GetFiles(generators, "*.dll").Select(f => $"/analyzer:{f}") : [], "Warm.cs",
            ];
            for (var i = 0; i < 2; i++)
                if (new Compile(home, directory, request).Run() is (not 0, var said)) Console.Error.WriteLine($"the sample does not compile: {said}");
        }
        catch (Exception error) { Console.Error.WriteLine($"the sample could not be compiled: {error}"); }
    }

    static bool IsManaged(string file)
    {
        using var stream = File.OpenRead(file);
        using var library = new System.Reflection.PortableExecutable.PEReader(stream);
        return library.HasMetadata;
    }
}
