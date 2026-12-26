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
/// helper coverage|mutate &lt;captured compile without extension&gt; &lt;Supercov.Runtime.dll&gt; &lt;output directory&gt; [first number]
/// Compiles a project again with exactly the options its own build used, from rewritten sources.
/// </summary>
static class Program
{
    static readonly Stopwatch Clock = Stopwatch.StartNew();
    static readonly List<(string, double)> Phases = [];
    static double last;
    static CSharpParseOptions parse = null!;
    static CSharpCompilation original = null!;
    static readonly List<string> Files = [];
    static readonly List<SyntaxTree> Trees = [];
    static readonly Dictionary<int, SyntaxTree> Rewritten = [];

    static void Phase(string name)
    {
        var now = Clock.Elapsed.TotalSeconds;
        Phases.Add((name, Math.Round(now - last, 3)));
        last = now;
    }

    static int Main(string[] argv)
    {
        var (mode, captured, runtime, output) = (argv[0], argv[1], argv[2], argv[3]);
        var first = argv.Length > 4 ? int.Parse(argv[4]) : 1;
        Directory.CreateDirectory(output);
        var facts = File.ReadAllLines(captured + ".target");
        var (target, directory) = (facts[0], facts[1]);
        var parsed = CSharpCommandLineParser.Default.Parse(File.ReadAllLines(captured + ".rsp"), directory, null);
        foreach (var e in parsed.Errors) Console.Error.WriteLine(e);
        parse = parsed.ParseOptions;

        var sources = parsed.SourceFiles.Select(f => f.Path).ToList();
        if (Directory.Exists(captured + ".generated")) sources.AddRange(Directory.GetFiles(captured + ".generated", "*.cs", SearchOption.AllDirectories));
        var trees = new SyntaxTree[sources.Count];
        Parallel.For(0, sources.Count, i =>
        {
            using var s = File.OpenRead(sources[i]);
            trees[i] = CSharpSyntaxTree.ParseText(SourceText.From(s, parsed.Encoding, parsed.ChecksumAlgorithm), parse, sources[i]);
        });
        Trees.AddRange(trees);
        Files.AddRange(sources);
        var references = parsed.MetadataReferences.Select(r => (MetadataReference)MetadataReference.CreateFromFile(Path.Combine(directory, r.Reference), r.Properties)).ToList();
        references.Add(MetadataReference.CreateFromFile(runtime));
        var suppressed = parsed.CompilationOptions.SpecificDiagnosticOptions.Where(o => o.Value == ReportDiagnostic.Suppress).ToDictionary(o => o.Key, o => o.Value);
        var options = parsed.CompilationOptions
            .WithGeneralDiagnosticOption(ReportDiagnostic.Default).WithSpecificDiagnosticOptions(suppressed).WithWarningLevel(0)
            .WithStrongNameProvider(new DesktopStrongNameProvider(parsed.KeyFileSearchPaths));
        var name = parsed.CompilationName ?? Path.GetFileNameWithoutExtension(parsed.OutputFileName!);
        original = CSharpCompilation.Create(name, trees, references, options);
        Phase("read and parse");

        // Files the build wrote itself (assembly attributes, generated code) are compiled as they are.
        var own = Enumerable.Range(0, Files.Count).Where(i => !IsGenerated(Files[i], Trees[i])).ToList();
        object map;
        CSharpCompilation final;
        if (mode == "coverage") (final, map) = Cover(own, first);
        else (final, map) = Switch(own, first);

        var emit = parsed.EmitOptions.WithDebugInformationFormat(parsed.EmitOptions.DebugInformationFormat == DebugInformationFormat.Embedded ? DebugInformationFormat.Embedded : DebugInformationFormat.PortablePdb);
        var resources = parsed.ManifestResources;
        var file = Path.Combine(output, Path.GetFileName(target));
        EmitResult result;
        using (var pe = File.Create(file))
        using (var pdb = File.Create(Path.ChangeExtension(file, ".pdb")))
        using (var win32 = final.CreateDefaultWin32Resources(true, parsed.NoWin32Manifest, null, null))
            result = final.Emit(pe, emit.DebugInformationFormat == DebugInformationFormat.Embedded ? null : pdb, null, win32, resources, emit);
        Phase("emit");
        var left = result.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error).Take(20).Select(d => d.ToString()).ToArray();
        foreach (var d in left) Console.Error.WriteLine(d);
        Phases.Add(("total", Math.Round(Clock.Elapsed.TotalSeconds, 3)));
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

    /// <summary>Errors in the given files only.</summary>
    static List<(int File, Diagnostic Error)> Errors(CSharpCompilation c, IEnumerable<int> files)
    {
        var found = new List<(int, Diagnostic)>();
        Parallel.ForEach(files, i =>
        {
            if (!Rewritten.TryGetValue(i, out var tree)) return;
            foreach (var d in c.GetSemanticModel(tree).GetDiagnostics())
                if (d.Severity == DiagnosticSeverity.Error) lock (found) found.Add((i, d));
        });
        return [.. found.OrderBy(f => f.Item1).ThenBy(f => f.Item2.Location.SourceSpan.Start)];
    }

    // ---- coverage

    static (CSharpCompilation, object) Cover(List<int> own, int first)
    {
        var map = new Map(first);
        var changed = own.ToHashSet();
        CSharpCompilation compilation = original;
        var rounds = new List<string>();
        for (var round = 0; round < 8 && changed.Count > 0; round++)
        {
            Parallel.ForEach(changed.ToList(), i => { var t = Parse(i, new Coverage(Trees[i], original.GetSemanticModel(Trees[i]), i, map).Run()); lock (Rewritten) Rewritten[i] = t; });
            compilation = Compilation();
            Phase($"rewrite {round + 1}");
            var errors = Errors(compilation, changed);
            Phase($"check {round + 1}");
            rounds.AddRange(errors.Take(10).Select(e => $"{round + 1}: {e.Error}"));
            changed.Clear();
            foreach (var (i, e) in errors)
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
        return (compilation, new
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

    static (CSharpCompilation, object) Switch(List<int> own, int first)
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
        CSharpCompilation compilation = original;
        var log = new List<string>();
        for (var round = 1; round <= 12 && changed.Count > 0; round++)
        {
            Parallel.ForEach(changed.ToList(), i => { var t = Render(i, byFile); lock (Rewritten) Rewritten[i] = t; });
            compilation = Compilation();
            Phase($"rewrite {round}");
            var errors = Errors(compilation, changed);
            Phase($"check {round}");
            log.Add($"round {round}: {changed.Count} files, {errors.Count} errors");
            log.AddRange(errors.Take(25).Select(e => $"  {e.Error}"));
            changed.Clear();
            var loose = new Dictionary<(int, TextSpan), List<Diagnostic>>();
            foreach (var (i, e) in errors)
            {
                var (inside, around, member) = Blame(Rewritten[i], e.Location.SourceSpan);
                if (inside is { } bad) { if (byId[bad].Dropped == null) byId[bad].Dropped = e.Id + " " + e.GetMessage(); changed.Add(i); }
                else if (around.Any(k => byId[k] is { Dropped: null, Level: < 3 }))
                {
                    foreach (var k in around.Where(k => byId[k].Dropped == null)) if (++byId[k].Level > 2) byId[k].Dropped = e.Id + " " + e.GetMessage();
                    changed.Add(i);
                }
                else if (member != null)
                {
                    if (!loose.TryGetValue((i, member.Span), out var l)) loose[(i, member.Span)] = l = [];
                    l.Add(e);
                }
                else log.Add($"  nobody to blame: {e}");
            }
            // Flow errors show up away from the mutant that causes them: try the candidates of the member one at a time.
            foreach (var ((i, span), errs) in loose)
            {
                if (changed.Contains(i)) continue;
                var suspects = Calls(Rewritten[i].GetRoot().FindNode(span)).Distinct().Where(k => byId.TryGetValue(k, out var m) && m.Dropped == null && m.Level > 0).ToList();
                if (suspects.Count == 0) suspects = [.. Calls(Rewritten[i].GetRoot().FindNode(span)).Distinct().Where(k => byId.TryGetValue(k, out var m) && m.Dropped == null)];
                var bad = new List<int>();
                foreach (var k in suspects)
                {
                    foreach (var o in suspects) if (o != k) byId[o].Dropped = "hidden";
                    var tree = Render(i, byFile);
                    foreach (var o in suspects) if (o != k) byId[o].Dropped = null;
                    if (compilation.ReplaceSyntaxTree(Rewritten[i], tree).GetSemanticModel(tree).GetDiagnostics().Any(d => d.Severity == DiagnosticSeverity.Error)) bad.Add(k);
                }
                log.Add($"  {Path.GetFileName(Files[i])} {errs[0].Id} {errs[0].GetMessage()}: {suspects.Count} suspects, {bad.Count} at fault");
                if (bad.Count == 0) bad = suspects;
                foreach (var k in bad) byId[k].Dropped = errs[0].Id + " " + errs[0].GetMessage();
                changed.Add(i);
            }
        }
        // The same rule as Stryker.NET: removing a block that has other mutants inside says little more than they do.
        foreach (var g in byFile.Values)
        {
            var built = g.Where(m => m.Dropped == null).ToList();
            foreach (var m in built.Where(m => m.Node is BlockSyntax)) m.Ignored = built.Any(o => o != m && o.Node != m.Node && m.Node.Span.Contains(o.Node.Span));
        }
        Phase("done");
        return (compilation, new
        {
            first, next, log,
            mutants = all.Select(m =>
            {
                var p = Trees[m.File].GetLineSpan(m.Node.Span);
                return new object?[] { m.Id, m.File, p.StartLinePosition.Line + 1, p.StartLinePosition.Character + 1, p.EndLinePosition.Line + 1, p.EndLinePosition.Character + 1, m.Name, m.Text, m.Level, m.Static ? 1 : 0, m.Dropped ?? (m.Ignored ? "ignored" : "built") };
            }),
        });
    }

    static SyntaxTree Render(int file, Dictionary<int, List<Mutant>> byFile) =>
        byFile.TryGetValue(file, out var mutants) ? Parse(file, new Mutate(Trees[file], original.GetSemanticModel(Trees[file]), mutants).Run()) : Trees[file];

    static int? Switched(ExpressionSyntax e) =>
        e is InvocationExpressionSyntax { ArgumentList.Arguments: { Count: 1 } a } i && a[0].Expression is LiteralExpressionSyntax { Token.Value: int id } && i.Expression.ToString() == "global::Supercov.S.On" ? id : null;

    /// <summary>The mutant whose copy holds the error, or the choices made around it, or the member it is in.</summary>
    static (int? Inside, List<int> Around, SyntaxNode? Member) Blame(SyntaxTree tree, TextSpan span)
    {
        var around = new List<int>();
        SyntaxNode? statement = null, member = null;
        for (var n = tree.GetRoot().FindNode(span, getInnermostNodeForTie: true); n != null; n = n.Parent)
        {
            if (n is ConditionalExpressionSyntax c && Switched(c.Condition) is { } k)
            {
                if (c.WhenTrue.FullSpan.Contains(span)) return (k, around, null);
                if (!c.WhenFalse.FullSpan.Contains(span)) around.Add(k);
            }
            if (n is IfStatementSyntax i && Switched(i.Condition) is { } j && i.Statement.FullSpan.Contains(span)) return (j, around, null);
            if (n is StatementSyntax and not BlockSyntax) statement ??= n;
            if (n is MemberDeclarationSyntax and not BaseTypeDeclarationSyntax and not BaseNamespaceDeclarationSyntax) { member = n; break; }
        }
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
