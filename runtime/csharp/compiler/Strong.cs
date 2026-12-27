using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>What the strong pass asks of a project: to be compiled with its mutants in the code, each behind a switch.</summary>
sealed partial class Compile
{
    const int MostRounds = 16;

    /// <summary>One file with its mutants, and how it is written now.</summary>
    sealed class Changed(SyntaxTree tree, List<Mutant> mutants)
    {
        public readonly SyntaxTree Original = tree;
        public readonly List<Mutant> Mutants = mutants;
        public SyntaxTree Current = tree;
        public bool ToWrite = true;
    }

    /// <summary>
    /// Compiles the project with the mutants that the file `plan` has for each of its own: `{path: [[number, line, column, line,
    /// column, mutator, replacement], ...]}`. The library goes into the directory `to`, and with it, for a project with tests,
    /// what runs them (`supercov-worker.dll`); to `report`, the numbers of the mutants the project has (`has`), and why one of them is not in the library (`dropped`). The project's
    /// own output is in `beside`.
    /// </summary>
    public (int Code, string Said) Switch(string plan, string to, string report, string beside)
    {
        var (original, why) = Project();
        if (original == null) return (1, why);
        using var wanted = JsonDocument.Parse(File.ReadAllText(plan));
        var dropped = new List<(int Number, string Why)>();
        var files = new List<Changed>();
        foreach (var (tree, _) in Own(original).Where(f => f.Left == null))
        {
            if (!wanted.RootElement.TryGetProperty(tree.FilePath, out var rows)) continue;
            var found = new Dictionary<(LinePositionSpan, string, string), Mutant>();
            foreach (var m in Finder.Find(tree, original.GetSemanticModel(tree))) found.TryAdd((tree.GetLineSpan(m.Node.Span).Span, m.Mutator, m.Replacement), m);
            var mutants = new List<Mutant>();
            foreach (var row in rows.EnumerateArray())
            {
                int Number(int at) => row[at].GetInt32();
                var span = new LinePositionSpan(new LinePosition(Number(1) - 1, Number(2) - 1), new LinePosition(Number(3) - 1, Number(4) - 1));
                // Another framework's build may have it.
                if (!found.TryGetValue((span, row[5].GetString()!, row[6].GetString()!), out var mutant)) continue;
                mutant.Number = Number(0);
                mutants.Add(mutant);
            }
            if (mutants.Count > 0) files.Add(new Changed(tree, mutants));
        }
        if (isTest) original = WithRunner(original, beside);
        var hooks = isTest ? Hooks.For(original, asked.ParseOptions, home, untold, toRun: true) : [];
        if (isTest && hooks.Count == 0) return (1, string.Join(", ", untold));
        var swapped = hooks.Any(h => h.Name == "MSTest")
            ? original.SyntaxTrees.AsParallel().Select(t => (Tree: t, Now: Hooks.Swap(t, original))).Where(t => t.Now != null).ToDictionary(t => t.Tree, t => t.Now!) : [];
        var byNumber = files.SelectMany(f => f.Mutants).ToDictionary(m => m.Number);
        for (var round = 1; round <= MostRounds; round++)
        {
            Parallel.ForEach(files.Where(f => f.ToWrite), f => Write(f, original));
            var written = files.ToDictionary(f => f.Original, f => f.Current);
            var compilation = original.RemoveAllSyntaxTrees().AddSyntaxTrees(
                [.. original.SyntaxTrees.Select(t => written.TryGetValue(t, out var now) || swapped.TryGetValue(t, out now) ? now : t), .. hooks.Select(h => h.Tree)]);
            var output = new Output(asked, compilation, directory);
            if (output.Result.Success)
            {
                output.SaveLibrary(to);
                dropped.AddRange(byNumber.Values.Where(m => m.Dropped != null).Select(m => (m.Number, m.Dropped!)));
                File.WriteAllText(report, JsonSerializer.Serialize(new { has = byNumber.Keys, dropped = dropped.Select(d => new object[] { d.Number, d.Why }) }));
                return isTest ? Library.Worker(home, to, original) : (0, "");
            }
            var errors = output.Result.Diagnostics.Where(IsError).ToList();
            if (!Drop(original, files, byNumber, errors)) return (1, Say(errors));
        }
        return (1, $"it does not compile with its mutants after {MostRounds} attempts");
    }

    /// <summary>MSTest's tests are run through what it has for VSTest, which a project need not name to have.</summary>
    static CSharpCompilation WithRunner(CSharpCompilation tests, string beside)
    {
        if (tests.GetTypeByMetadataName("Microsoft.VisualStudio.TestTools.UnitTesting.TestMethodAttribute") == null || tests.GetTypeByMetadataName("Microsoft.VisualStudio.TestPlatform.ObjectModel.Adapter.ITestExecutor") != null) return tests;
        var path = Path.Combine(beside, "Microsoft.VisualStudio.TestPlatform.ObjectModel.dll");
        return File.Exists(path) ? tests.AddReferences(References.Of(path, default)) : tests;
    }

    static void Write(Changed file, CSharpCompilation project)
    {
        var text = file.Original.GetText();
        var written = new Switches(file.Original, project.GetSemanticModel(file.Original), file.Mutants).Run();
        file.Current = file.Original.WithChangedText(SourceText.From(written, text.Encoding ?? Encoding.UTF8, text.ChecksumAlgorithm));
        file.ToWrite = false;
    }

    static string Reason(Diagnostic error) => $"{error.Id}: {error.GetMessage(CultureInfo.InvariantCulture)}";

    // ---- whose fault an error is

    /// <summary>Errors about what is assigned or returned on some way through a method.</summary>
    static readonly HashSet<string> Flow = ["CS0165", "CS0177", "CS0269", "CS0170", "CS0171", "CS0188", "CS0161", "CS1643", "CS0163", "CS8070"];

    /// <summary>
    /// Takes the mutants out that the compiler does not accept, or makes their choice further out: around the statement, then
    /// around the block. False where no error is a mutant's.
    /// </summary>
    static bool Drop(CSharpCompilation project, List<Changed> files, Dictionary<int, Mutant> byNumber, List<Diagnostic> errors)
    {
        var better = false;
        var byTree = files.ToDictionary(f => f.Current);
        void Widen(Mutant m, Diagnostic error) { if (++m.Level > 2) m.Dropped = Reason(error); }
        var members = new Dictionary<(Changed File, int From, int To), (Diagnostic Error, bool Loose)>();
        foreach (var error in errors)
        {
            if (error.Location.SourceTree is not { } tree || !byTree.TryGetValue(tree, out var file)) continue;
            var (inside, around, member) = Blame(tree, error.Location.SourceSpan);
            if (inside is { } bad)
            {
                byNumber[bad].Dropped ??= Reason(error);
                better = file.ToWrite = true;
            }
            var open = around.Select(k => byNumber[k]).Where(m => m is { Dropped: null, Level: < 3 }).ToList();
            // A variable that is no longer always assigned shows wherever it is used next, so the whole member is looked at.
            if (member != null && (Flow.Contains(error.Id) || inside == null && open.Count == 0))
            {
                var lines = tree.GetLineSpan(member.Span);
                var key = (file, lines.StartLinePosition.Line, lines.EndLinePosition.Line);
                members[key] = (error, inside == null || members.TryGetValue(key, out var before) && before.Loose);
            }
            else if (inside == null && open.Count > 0)
            {
                foreach (var m in open) Widen(m, error);
                better = file.ToWrite = true;
            }
        }
        foreach (var ((file, from, to), (error, loose)) in members)
        {
            bool Within(Mutant m) => file.Original.GetLineSpan(m.Node.Span).StartLinePosition.Line is var line && line >= from && line <= to;
            var suspects = file.Mutants.Where(m => m.Dropped == null && Within(m) && MovesFlow(m)).ToList();
            var guilty = new ConcurrentBag<Mutant>();
            var model = project.GetSemanticModel(file.Original);
            Parallel.ForEach(suspects, m =>
            {
                var tree = file.Original.WithChangedText(SourceText.From(new Switches(file.Original, model, [m]).Run(), Encoding.UTF8));
                var text = tree.GetText();
                var span = TextSpan.FromBounds(text.Lines[from].Start, text.Lines[to].End);
                if (project.ReplaceSyntaxTree(file.Original, tree).GetSemanticModel(tree).GetDiagnostics(span).Any(IsError)) guilty.Add(m);
            });
            var bad = guilty.ToList();
            if (bad.Count == 0 && loose && !file.ToWrite) bad = suspects;
            foreach (var m in bad)
            {
                if (m.Level > 0) m.Dropped = Reason(error);
                else Widen(m, error);
            }
            if (bad.Count > 0) better = file.ToWrite = true;
        }
        return better;
    }

    static bool MovesFlow(Mutant m) => m.Level > 0 || m.Node.Kind() is SyntaxKind.TrueLiteralExpression or SyntaxKind.FalseLiteralExpression
        || m.Host != null && m.Host.DescendantNodesAndSelf().Any(n => n is AssignmentExpressionSyntax or SingleVariableDesignationSyntax || n is ArgumentSyntax a && a.RefKindKeyword.IsKind(SyntaxKind.OutKeyword));

    static int? Switched(ExpressionSyntax e) =>
        e is InvocationExpressionSyntax { ArgumentList.Arguments: { Count: 1 } a } i && a[0].Expression is LiteralExpressionSyntax { Token.Value: int id } && i.Expression.ToString() == "global::Supercov.S.M" ? id : null;

    /// <summary>The mutant whose code holds the error, or the choices made around it, and the member it is in.</summary>
    static (int? Inside, List<int> Around, SyntaxNode? Member) Blame(SyntaxTree tree, TextSpan span)
    {
        var around = new List<int>();
        int? inside = null;
        SyntaxNode? statement = null, member = null;
        var at = tree.GetRoot().FindNode(span, getInnermostNodeForTie: true);
        for (var n = at; n != null; n = n.Parent)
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
        foreach (var n in at.AncestorsAndSelf().TakeWhile(n => n.Span == span || n is ParenthesizedExpressionSyntax or ArgumentSyntax or EqualsValueClauseSyntax))
            foreach (var c in n.DescendantNodesAndSelf(x => x.Span == n.Span || x is ParenthesizedExpressionSyntax or ConditionalExpressionSyntax).OfType<ConditionalExpressionSyntax>())
                if (Switched(c.Condition) is { } k && !around.Contains(k)) around.Add(k);
        if (around.Count == 0 && statement != null)
            foreach (var c in statement.DescendantNodes(x => x == statement || x is not StatementSyntax).OfType<ConditionalExpressionSyntax>())
                if (Switched(c.Condition) is { } k) around.Add(k);
        return (null, around, member);
    }
}
