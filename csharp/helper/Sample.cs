namespace Supercov.Helper;

/// <summary>A little of everything the rewriter meets, compiled once so that the first real compile finds its code ready.</summary>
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

    public static void Run(string at, string runtime, string target, Func<string[], int> compile)
    {
        var directory = Path.Combine(at, "warm");
        Directory.CreateDirectory(directory);
        File.WriteAllText(Path.Combine(directory, "Warm.cs"), Text);
        var framework = Path.GetDirectoryName(typeof(object).Assembly.Location)!;
        // The generators that come with .NET run in nearly every project. Each version of .NET has its own copy, so the project's version it is.
        string[] places = [Path.Combine(framework, "..", "..", "..", "packs", "Microsoft.NETCore.App.Ref"), Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".nuget", "packages", "microsoft.netcore.app.ref")];
        var pack = places.Select(Path.GetFullPath).Where(Directory.Exists).SelectMany(Directory.GetDirectories).LastOrDefault(d => ("net" + Path.GetFileName(d)).StartsWith(target + "."));
        var known = pack == null ? "" : Path.Combine(pack, "ref", target);
        var references = (Directory.Exists(known) ? Directory.GetFiles(known, "*.dll") : [.. Directory.GetFiles(framework, "System*.dll"), Path.Combine(framework, "netstandard.dll")]).Where(Managed).Select(f => $"/reference:{f}");
        var generators = pack == null ? [] : Directory.GetFiles(Path.Combine(pack, "analyzers", "dotnet", "cs"), "*.dll").Select(f => $"/analyzer:{f}");
        Console.WriteLine($"warming up with {pack}");
        File.WriteAllLines(Path.Combine(directory, "Warm.rsp"), ["/nologo", "/target:library", "/langversion:latest", "/nullable:enable", "/debug:portable", $"/out:{directory}/Warm.dll", .. references, .. generators, "Warm.cs"]);
        File.WriteAllLines(Path.Combine(directory, "Warm.target"), [$"{directory}/Warm.dll", directory, "Warm", ""]);
        for (var i = 0; i < 2; i++) compile(["coverage", Path.Combine(directory, "Warm"), runtime, Path.Combine(directory, "out"), "instead"]);
    }

    static bool Managed(string file)
    {
        using var stream = File.OpenRead(file);
        using var pe = new System.Reflection.PortableExecutable.PEReader(stream);
        return pe.HasMetadata;
    }
}
