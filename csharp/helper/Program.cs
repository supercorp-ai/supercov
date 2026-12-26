using System.Diagnostics;
using System.Reflection;
using System.Text;
using System.Text.Json;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Emit;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Helper;

/// <summary>
/// helper coverage|mutate|plain &lt;captured compile without extension&gt; &lt;Supercov.Runtime.dll&gt; &lt;output directory&gt; [first number|instead]
/// Compiles a project with exactly the options its own build uses, from rewritten sources: again, or instead of the build's own compile.
/// </summary>
static class Program
{
    static readonly Stopwatch Clock = Stopwatch.StartNew();
    static double started;
    static readonly List<(string, double)> Phases = [];
    static double last;
    static CSharpParseOptions parse = null!;
    static CSharpCompilation original = null!;
    static readonly List<string> Files = [];
    static readonly List<SyntaxTree> Trees = [];
    static readonly Dictionary<int, SyntaxTree> Rewritten = [];
    static Func<CSharpCompilation, EmitResult> write = null!;

    static void Phase(string name)
    {
        var now = Clock.Elapsed.TotalSeconds;
        Phases.Add((name, Math.Round(now - last, 3)));
        last = now;
    }

    /// <summary>SUPERCOV_REPEAT does the same work several times in one process: what it would cost in a helper that stays running.</summary>
    static int Main(string[] argv)
    {
        if (argv[0] == "serve") return Serve(argv[1], argv[2], argv[3]);
        if (argv[0] == "places") return Places(argv[1], argv[2], argv[3]);
        var code = Once(argv);
        for (var i = 1; i < (int.TryParse(Environment.GetEnvironmentVariable("SUPERCOV_REPEAT"), out var n) ? n : 1); i++) Again(argv);
        Console.WriteLine($"process: {(DateTime.Now - Process.GetCurrentProcess().StartTime).TotalSeconds:0.00} s since it started, {Clock.Elapsed.TotalSeconds:0.00} s since Main");
        return code;
    }

    /// <summary>places &lt;captured compile&gt; &lt;list of files&gt; &lt;output&gt; : the same list as the Rust parser writes, to compare the two.</summary>
    static int Places(string captured, string list, string output)
    {
        var options = CSharpCommandLineParser.Default.Parse(File.ReadAllLines(captured + ".rsp"), File.ReadAllLines(captured + ".target")[1], null).ParseOptions;
        var o = new StringBuilder();
        foreach (var (path, file) in File.ReadAllLines(list).Select((p, i) => (p, i)))
        {
            var bytes = File.ReadAllBytes(path);
            var bom = bytes is [0xEF, 0xBB, 0xBF, ..] ? 3 : 0;
            var text = Encoding.UTF8.GetString(bytes, bom, bytes.Length - bom);
            var at = new int[text.Length + 1];
            at[0] = bom;
            // The second half of a surrogate pair adds nothing: the pair is four bytes together.
            for (var i = 0; i < text.Length; i++) at[i + 1] = at[i] + (char.IsLowSurrogate(text[i]) ? 0 : char.IsHighSurrogate(text[i]) ? 4 : text[i] < 0x80 ? 1 : text[i] < 0x800 ? 2 : 3);
            void Say(string name, SyntaxNode n) => o.Append(file).Append(' ').Append(name).Append(' ').Append(at[n.SpanStart]).Append(' ').Append(at[n.Span.End]).Append('\n');
            foreach (var n in CSharpSyntaxTree.ParseText(text, options).GetRoot().DescendantNodes())
            {
                switch (n)
                {
                    case BlockSyntax: Say("block", n); break;
                    case SwitchSectionSyntax or SwitchExpressionArmSyntax: Say("case", n); break;
                    case BinaryExpressionSyntax b when b.Kind() is SyntaxKind.LogicalAndExpression or SyntaxKind.LogicalOrExpression: Say("left", b.Left); Say("right", b.Right); break;
                    case StatementSyntax: Say("statement", n); break;
                }
                if (n switch { IfStatementSyntax x => x.Condition, WhileStatementSyntax x => x.Condition, DoStatementSyntax x => x.Condition, ForStatementSyntax x => x.Condition, ConditionalExpressionSyntax x => x.Condition, _ => null } is { } c) Say("condition", c);
            }
        }
        File.WriteAllText(output, o.ToString());
        return 0;
    }

    static int Again(string[] argv)
    {
        Phases.Clear(); Files.Clear(); Trees.Clear(); Rewritten.Clear();
        started = last = Clock.Elapsed.TotalSeconds;
        return Once(argv);
    }

    /// <summary>
    /// serve &lt;port file&gt; &lt;Supercov.Runtime.dll&gt; &lt;target framework&gt; : stays running, as the SDK's compiler server does. It is started together
    /// with the build and gets ready on a sample while the build is still finding out what to compile.
    /// </summary>
    static int Serve(string file, string runtime, string target)
    {
        var listener = new System.Net.Sockets.TcpListener(System.Net.IPAddress.Loopback, 0);
        listener.Start();
        File.WriteAllText(file + ".new", ((System.Net.IPEndPoint)listener.LocalEndpoint).Port.ToString());
        File.Move(file + ".new", file, true);
        Sample.Run(Path.GetDirectoryName(Path.GetFullPath(file))!, runtime, target, Again);
        while (true)
        {
            using var client = listener.AcceptTcpClient();
            using var stream = client.GetStream();
            var asked = new StreamReader(stream).ReadLine();
            if (asked == null || asked == "stop") return 0;
            var code = 1;
            string said;
            try { code = Again(asked.Split('\t')); said = string.Join(", ", Phases.Select(p => $"{p.Item1} {p.Item2:0.000}")); }
            catch (Exception e) { said = e.ToString(); }
            stream.Write(Encoding.UTF8.GetBytes($"{(code == 0 ? "ok" : "FAILED")} {said}\n"));
        }
    }

    static int Once(string[] argv)
    {
        var (mode, captured, runtime, output) = (argv[0], argv[1], argv[2], argv[3]);
        var instead = argv.Length > 4 && argv[4] == "instead";
        var first = argv.Length > 4 && !instead ? int.Parse(argv[4]) : 1;
        Directory.CreateDirectory(output);
        var facts = File.ReadAllLines(captured + ".target");
        var (target, directory) = (facts[0], facts[1]);
        var parsed = CSharpCommandLineParser.Default.Parse(File.ReadAllLines(captured + ".rsp"), directory, null);
        foreach (var e in parsed.Errors) Console.Error.WriteLine(e);
        parse = parsed.ParseOptions;

        var sources = parsed.SourceFiles.Select(f => f.Path).ToList();
        if (!instead && Directory.Exists(captured + ".generated")) sources.AddRange(Directory.GetFiles(captured + ".generated", "*.cs", SearchOption.AllDirectories));
        var trees = new SyntaxTree[sources.Count];
        Parallel.For(0, sources.Count, i =>
        {
            using var s = File.OpenRead(sources[i]);
            trees[i] = CSharpSyntaxTree.ParseText(SourceText.From(s, parsed.Encoding, parsed.ChecksumAlgorithm), parse, sources[i]);
        });
        Trees.AddRange(trees);
        Files.AddRange(sources);
        var references = parsed.MetadataReferences.Select(r => (MetadataReference)MetadataReference.CreateFromFile(Path.Combine(directory, r.Reference), r.Properties)).ToList();
        if (mode != "plain") references.Add(MetadataReference.CreateFromFile(runtime));
        var suppressed = parsed.CompilationOptions.SpecificDiagnosticOptions.Where(o => o.Value == ReportDiagnostic.Suppress).ToDictionary(o => o.Key, o => o.Value);
        var options = parsed.CompilationOptions
            .WithGeneralDiagnosticOption(ReportDiagnostic.Default).WithSpecificDiagnosticOptions(suppressed).WithWarningLevel(0)
            .WithStrongNameProvider(new DesktopStrongNameProvider(parsed.KeyFileSearchPaths))
            .WithSourceReferenceResolver(new SourceFileResolver([], directory, parsed.PathMap));
        var name = parsed.CompilationName ?? Path.GetFileNameWithoutExtension(parsed.OutputFileName!);
        original = CSharpCompilation.Create(name, trees, references, options);
        Phase("read and parse");
        if (instead)
        {
            original = Generators.Run(parsed, directory, original);
            Trees.AddRange(original.SyntaxTrees.Skip(sources.Count));
            Files.AddRange(Trees.Skip(sources.Count).Select(t => t.FilePath));
            Phase("generators");
        }

        // Files the build wrote itself (assembly attributes, generated code) are compiled as they are.
        var own = Enumerable.Range(0, sources.Count).Where(i => !IsGenerated(Files[i], Trees[i])).ToList();
        var emit = parsed.EmitOptions.WithDebugInformationFormat(parsed.EmitOptions.DebugInformationFormat == DebugInformationFormat.Embedded ? DebugInformationFormat.Embedded : DebugInformationFormat.PortablePdb);
        var file = instead ? Path.Combine(parsed.OutputDirectory, parsed.OutputFileName!) : Path.Combine(output, Path.GetFileName(target));
        write = final =>
        {
            Stream? Create(string? path) { if (path == null) return null; Directory.CreateDirectory(Path.GetDirectoryName(path)!); return File.Create(path); }
            using var pe = Create(file)!;
            using var pdb = emit.DebugInformationFormat == DebugInformationFormat.Embedded ? null : Create(instead && parsed.PdbPath != null ? parsed.PdbPath : Path.ChangeExtension(file, ".pdb"));
            using var win32 = final.CreateDefaultWin32Resources(true, parsed.NoWin32Manifest, null, null);
            // What the build expects from its compiler: also the assembly other projects are compiled against, and the documentation.
            using var reference = instead ? Create(parsed.OutputRefFilePath) : null;
            using var docs = instead ? Create(parsed.DocumentationPath) : null;
            return final.Emit(pe, pdb, docs, win32, parsed.ManifestResources, emit, metadataPEStream: reference);
        };
        var (result, map) = mode switch { "coverage" => Cover(own, first), "plain" => (write(original), new object()), _ => Switch(own, first) };
        var left = result.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error).Take(20).Select(d => d.ToString()).ToArray();
        foreach (var d in left) Console.Error.WriteLine(d);
        Phases.Add(("total", Math.Round(Clock.Elapsed.TotalSeconds - started, 3)));
        File.WriteAllText(Path.Combine(output, "map.json"), JsonSerializer.Serialize(new { assembly = name, target, ok = result.Success, errors = left, phases = Phases.ToDictionary(p => p.Item1, p => p.Item2), files = Files, map }));
        Console.WriteLine($"{mode} {name}: {(result.Success ? "ok" : "FAILED")} {string.Join(", ", Phases.Select(p => $"{p.Item1} {p.Item2:0.00}"))}");
        return result.Success ? 0 : 1;
    }

    static bool IsGenerated(string path, SyntaxTree tree)
    {
        var p = path.Replace('\\', '/');
        if (p.Contains("/obj/") || p.Contains(".generated/") || p.EndsWith(".g.cs") || p.EndsWith(".Designer.cs")) return true;
        return tree.GetRoot().GetLeadingTrivia().ToString().Contains("<auto-generated", StringComparison.OrdinalIgnoreCase);
    }

    static SyntaxTree Parse(int file, string text)
    {
        var o = Trees[file];
        return CSharpSyntaxTree.ParseText(SourceText.From(text, o.Encoding ?? Encoding.UTF8, o.GetText().ChecksumAlgorithm), parse, o.FilePath);
    }

    static CSharpCompilation Compilation() => original.RemoveAllSyntaxTrees().AddSyntaxTrees(Trees.Select((t, i) => Rewritten.GetValueOrDefault(i, t)));

    /// <summary>A failed build's errors, by file. Building at once saves a pass over the code when nothing is wrong.</summary>
    static List<(int File, Diagnostic Error)> Errors(EmitResult r)
    {
        var files = Rewritten.ToDictionary(p => p.Value, p => p.Key);
        return [.. r.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error).Select(d => (d.Location.SourceTree is { } t && files.TryGetValue(t, out var i) ? i : -1, d))
            .OrderBy(f => f.Item1).ThenBy(f => f.d.Location.SourceSpan.Start)];
    }

    // ---- coverage

    static (EmitResult, object) Cover(List<int> own, int first)
    {
        var map = new Map(first);
        var changed = own.ToHashSet();
        EmitResult result = null!;
        var rounds = new List<string>();
        for (var round = 0; round < 12 && changed.Count > 0; round++)
        {
            Parallel.ForEach(changed.ToList(), i => { var t = Parse(i, new Coverage(Trees[i], original.GetSemanticModel(Trees[i]), i, map).Run()); lock (Rewritten) Rewritten[i] = t; });
            Phase($"rewrite {round + 1}");
            result = write(Compilation());
            Phase($"compile {round + 1}");
            if (result.Success) break;
            var errors = Errors(result);
            rounds.AddRange(errors.Take(10).Select(e => $"{round + 1}: {e.Error}"));
            changed.Clear();
            foreach (var (i, e) in errors.Where(x => x.File >= 0))
            {
                // The smallest piece of code around the error that has probes loses them.
                for (var n = Rewritten[i].GetRoot().FindNode(e.Location.SourceSpan, getInnermostNodeForTie: true); n != null; n = n.Parent)
                {
                    var ids = Calls(n).ToList();
                    if (ids.Count == 0 || ids.All(map.Bad.Contains)) continue;
                    foreach (var id in ids) map.Bad.Add(id);
                    changed.Add(i);
                    break;
                }
            }
        }
        foreach (var id in map.Bad) { map.Functions.Remove(id); map.Statements.Remove(id); map.Arms.Remove(id); }
        foreach (var (key, d) in map.Decisions.ToList()) if (d.Ends.Any(e => map.Bad.Contains(e.Id))) map.Decisions.Remove(key);
        return (result, new
        {
            first, next = map.Next, bad = map.Bad, rounds, counts = map.Counts,
            functions = map.Functions.Select(p => Row(p.Key, p.Value)), statements = map.Statements.Select(p => Row(p.Key, p.Value)), arms = map.Arms.Select(p => Row(p.Key, p.Value)),
            decisions = map.Decisions.Values.OrderBy(d => d.File).ThenBy(d => d.At[0]).ThenBy(d => d.At[1]).Select(d => new { file = d.File, at = d.At, conditions = d.Conditions, ends = d.Ends.Select(e => new object[] { e.Id, e.Outcome ? 1 : 0, e.Values.Select(v => (int)v).ToArray() }) }),
        });
    }

    static object[] Row(int id, object[] rest) => [id, .. rest];

    static IEnumerable<int> Calls(SyntaxNode n)
    {
        foreach (var i in n.DescendantNodesAndSelf().OfType<InvocationExpressionSyntax>())
            if (i.Expression.ToString().StartsWith("global::Supercov.S.") && i.ArgumentList.Arguments.Count > 0 && i.ArgumentList.Arguments[0].Expression is LiteralExpressionSyntax { Token.Value: int id }) yield return id;
    }

    // ---- mutants

    static (EmitResult, object) Switch(List<int> own, int first)
    {
        var all = new List<Mutant>();
        foreach (var i in own)
        {
            var finder = new Finder(original.GetSemanticModel(Trees[i]), i, all);
            foreach (var n in Trees[i].GetRoot().DescendantNodesAndSelf(n => !Mutate.Skips(n))) if (!Mutate.Skips(n)) finder.Visit(n);
        }
        var next = first;
        foreach (var m in all) m.Id = next++;
        var byId = all.ToDictionary(m => m.Id);
        var byFile = all.GroupBy(m => m.File).ToDictionary(g => g.Key, g => g.ToList());
        Phase("find mutants");

        var changed = own.ToHashSet();
        var compilation = original;
        EmitResult result = null!;
        var log = new List<string>();
        // The same rule as Stryker.NET: removing a block that has other mutants inside says little more than they do.
        void Shade()
        {
            foreach (var g in byFile.Values)
            {
                var alive = g.Where(m => m.Dropped == null).ToList();
                foreach (var m in alive.Where(m => m.Node is BlockSyntax))
                {
                    var covered = alive.Any(o => o.Node != m.Node && m.Node.Span.Contains(o.Node.Span));
                    if (m.Ignored == covered) continue;
                    m.Ignored = covered;
                    changed.Add(m.File);
                }
            }
        }
        Shade();
        for (var round = 1; round <= 16 && changed.Count > 0; round++)
        {
            Parallel.ForEach(changed.ToList(), i => { var t = Render(i, byFile); lock (Rewritten) Rewritten[i] = t; });
            Phase($"rewrite {round}");
            compilation = Compilation();
            result = write(compilation);
            Phase($"compile {round}");
            if (result.Success)
            {
                changed.Clear();
                Shade();
                continue;
            }
            var errors = Errors(result);
            log.Add($"round {round}: {changed.Count} files, {errors.Count} errors");
            log.AddRange(errors.Take(25).Select(e => $"  {e.Error}"));
            changed.Clear();
            var members = new Dictionary<(int File, int From, int To), (Diagnostic Error, bool Loose)>();
            foreach (var (i, e) in errors)
            {
                if (i < 0) { log.Add($"  outside the rewritten files: {e}"); continue; }
                var (inside, around, member) = Blame(Rewritten[i], e.Location.SourceSpan);
                if (inside is { } bad) { byId[bad].Dropped ??= e.Id + " " + e.GetMessage(); changed.Add(i); }
                var open = around.Where(k => byId[k] is { Dropped: null, Level: < 3 }).ToList();
                // An assignment that no longer always happens shows up wherever the variable is used next, so look at the whole member.
                if (member != null && (Flow.Contains(e.Id) || inside == null && open.Count == 0))
                {
                    var lines = Rewritten[i].GetLineSpan(member.Span);
                    var key = (i, lines.StartLinePosition.Line, lines.EndLinePosition.Line);
                    members[key] = (e, inside == null || members.TryGetValue(key, out var before) && before.Loose);
                }
                else if (inside == null && open.Count > 0)
                {
                    foreach (var k in open) if (++byId[k].Level > 2) byId[k].Dropped = e.Id + " " + e.GetMessage();
                    changed.Add(i);
                }
                else if (inside == null) log.Add($"  nobody to blame: {e}");
            }
            foreach (var ((i, from, to), (e, loose)) in members)
            {
                bool Within(Mutant m) { var l = Trees[i].GetLineSpan(m.Node.Span).StartLinePosition.Line; return l >= from && l <= to; }
                var suspects = byFile.GetValueOrDefault(i, []).Where(m => m.Dropped == null && Within(m) && MovesFlow(m)).ToList();
                var bad = new List<Mutant>();
                var model = original.GetSemanticModel(Trees[i]);
                Parallel.ForEach(suspects, m =>
                {
                    var tree = Parse(i, new Mutate(Trees[i], model, [m]).Run());
                    var text = tree.GetText();
                    var span = TextSpan.FromBounds(text.Lines[from].Start, text.Lines[to].End);
                    if (original.ReplaceSyntaxTree(Trees[i], tree).GetSemanticModel(tree).GetDiagnostics(span).Any(d => d.Severity == DiagnosticSeverity.Error)) lock (bad) bad.Add(m);
                });
                log.Add($"  {Path.GetFileName(Files[i])}:{from + 1} {e.Id} {e.GetMessage()}: {suspects.Count} suspects, {bad.Count} at fault");
                if (bad.Count == 0 && loose && !changed.Contains(i)) bad = suspects;
                foreach (var m in bad) if (m.Level > 0 || ++m.Level > 2) m.Dropped = e.Id + " " + e.GetMessage();
                if (bad.Count > 0) changed.Add(i);
            }
            Shade();
        }
        Phase("done");
        return (result, new
        {
            first, next, log,
            mutants = all.Select(m =>
            {
                var p = Trees[m.File].GetLineSpan(m.Node.Span);
                return new object?[] { m.Id, m.File, p.StartLinePosition.Line + 1, p.StartLinePosition.Character + 1, p.EndLinePosition.Line + 1, p.EndLinePosition.Character + 1, m.Name, m.Text, m.Level, m.Static ? 1 : 0, m.Dropped ?? (m.Ignored ? "ignored" : "built") };
            }),
        });
    }

    /// <summary>Errors about what is assigned or returned on some path.</summary>
    static readonly HashSet<string> Flow = ["CS0165", "CS0177", "CS0269", "CS0170", "CS0171", "CS0188", "CS0161", "CS1643", "CS0163", "CS8070"];

    static bool MovesFlow(Mutant m) => m.Level > 0 || m.Node.Kind() is SyntaxKind.TrueLiteralExpression or SyntaxKind.FalseLiteralExpression
        || m.Host != null && m.Host.DescendantNodesAndSelf().Any(n => n is AssignmentExpressionSyntax or SingleVariableDesignationSyntax || n is ArgumentSyntax a && a.RefKindKeyword.IsKind(SyntaxKind.OutKeyword));

    static SyntaxTree Render(int file, Dictionary<int, List<Mutant>> byFile) =>
        byFile.TryGetValue(file, out var mutants) ? Parse(file, new Mutate(Trees[file], original.GetSemanticModel(Trees[file]), mutants).Run()) : Trees[file];

    static int? Switched(ExpressionSyntax e) =>
        e is InvocationExpressionSyntax { ArgumentList.Arguments: { Count: 1 } a } i && a[0].Expression is LiteralExpressionSyntax { Token.Value: int id } && i.Expression.ToString() == "global::Supercov.S.On" ? id : null;

    /// <summary>The mutant whose copy holds the error, or the choices made around it, or the member it is in.</summary>
    static (int? Inside, List<int> Around, SyntaxNode? Member) Blame(SyntaxTree tree, TextSpan span)
    {
        var around = new List<int>();
        int? inside = null;
        SyntaxNode? statement = null, member = null;
        for (var n = tree.GetRoot().FindNode(span, getInnermostNodeForTie: true); n != null; n = n.Parent)
        {
            if (n is ConditionalExpressionSyntax c && Switched(c.Condition) is { } k && inside == null)
            {
                if (c.WhenTrue.FullSpan.Contains(span)) inside = k;
                else if (!c.WhenFalse.FullSpan.Contains(span)) around.Add(k);
            }
            if (n is IfStatementSyntax i && Switched(i.Condition) is { } j && inside == null && i.Statement.FullSpan.Contains(span)) inside = j;
            if (n is StatementSyntax and not BlockSyntax) statement ??= n;
            if (n is MemberDeclarationSyntax and not BaseTypeDeclarationSyntax and not BaseNamespaceDeclarationSyntax) { member = n; break; }
        }
        if (inside != null) return (inside, [], member);
        // The whole choice is what the error points at.
        foreach (var n in tree.GetRoot().FindNode(span, getInnermostNodeForTie: true).AncestorsAndSelf().TakeWhile(n => n.Span == span || n is ParenthesizedExpressionSyntax or ArgumentSyntax or EqualsValueClauseSyntax))
            foreach (var c in n.DescendantNodesAndSelf(x => x.Span == n.Span || x is ParenthesizedExpressionSyntax or ConditionalExpressionSyntax).OfType<ConditionalExpressionSyntax>())
                if (Switched(c.Condition) is { } k && !around.Contains(k)) around.Add(k);
        if (around.Count == 0 && statement != null)
            foreach (var c in statement.DescendantNodes(x => x == statement || x is not StatementSyntax).OfType<ConditionalExpressionSyntax>())
                if (Switched(c.Condition) is { } k) around.Add(k);
        return (null, around, member);
    }
}
