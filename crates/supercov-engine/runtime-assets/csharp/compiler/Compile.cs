using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Emit;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>
/// Compiles one project for one framework, as its build asks the compiler to: with probes where it is measured, and with the
/// hooks of its test frameworks where it has tests. A request is the directory the build compiles in, the project's file, the
/// framework, whether it has tests, whether its own code is measured all the same (a repository with one project has both in
/// it), where to write what the probes stand for, and then the compiler's own arguments.
/// </summary>
sealed partial class Compile(string home, string copy, List<string> request)
{
    const int Rounds = 12;
    readonly string directory = request[0], project = request[1], framework = request[2], map = Path.GetFullPath(request[5], request[0]);
    readonly bool isTest = request[3] == "true", alone = request[4] == "true";
    /// <summary>Why the project is not measured, and which of its tests are not told apart.</summary>
    readonly List<string> unmeasured = [], untold = [];
    CSharpCommandLineArguments asked = null!;

    /// <summary>One source file, and how it is compiled.</summary>
    sealed class Piece(SyntaxTree tree)
    {
        public readonly SyntaxTree Original = tree;
        public SyntaxTree Current = tree;
        /// <summary>What its probes stand for, where it is to have any.</summary>
        public FileMap? Map;
        /// <summary>Why it has none, though it is the project's own code: empty where that is not for something in it.</summary>
        public string? Left;
        /// <summary>The file with probes that are numbered within it, and the number of the first among all.</summary>
        public string Text = "";
        public int First = -1;
        public bool ToWrite;

        public void Leave(string why = "") => (Map, Left, Current) = (null, why, Original);
    }

    /// <summary>The answer that leaves the project to the SDK's own compiler, with why.</summary>
    const int NotMeasured = int.MinValue;

    public (int Code, string Said) Run() => Try(Work);

    public (int Code, string Said) Try(Func<(int, string)> work)
    {
        try { return work(); }
        catch (Exception error)
        {
            Console.Error.WriteLine($"{project} ({framework}): {error}");
            return (NotMeasured, error.Message.ReplaceLineEndings(" "));
        }
    }

    (int, string) Work()
    {
        var (original, why) = Project();
        if (original == null) return (1, why);
        var pieces = original.SyntaxTrees.Select(t => new Piece(t)).ToList();
        (CSharpCompilation Compilation, Output Output)? written = null;
        try
        {
            written = Cover(original, pieces, out var broken);
            if (broken != null) return (1, broken);
        }
        catch (Exception error) when (error is not IOException)
        {
            Console.Error.WriteLine($"{project} ({framework}): {error}");
            unmeasured.Add($"the project is compiled without probes: {error.Message.ReplaceLineEndings(" ")}");
        }
        if (written == null)
        {
            // Whatever is wrong with the probes, the project itself is compiled.
            foreach (var piece in pieces.Where(p => p.Map != null)) piece.Leave();
            var plain = new Output(asked, original, directory);
            if (!plain.Result.Success) return (1, Say(plain.Result.Diagnostics));
            written = (original, plain);
        }
        written.Value.Output.Save();
        Save(pieces, isTest ? Tests.List(written.Value.Compilation) : []);
        return (0, "");
    }

    /// <summary>The project with what its source generators add, or why there is none.</summary>
    (CSharpCompilation?, string) Project()
    {
        asked = CSharpCommandLineParser.Default.Parse(request.Skip(6), directory, null);
        if (asked.Errors.Any(IsError)) return (null, Say(asked.Errors));
        var (original, missing) = Read();
        if (original == null) return (null, missing);
        original = Generators.Run(asked, directory, copy, original, out var generated);
        return generated.Any(IsError) ? (null, Say(generated)) : (original, "");
    }

    static bool IsError(Diagnostic d) => d.Severity == DiagnosticSeverity.Error;

    /// <summary>Errors as the compiler writes them, which is how a build recognizes them.</summary>
    static string Say(IEnumerable<Diagnostic> said) => string.Join('\n', said.Where(IsError).Select(d => d.ToString()).Distinct());

    // ---- what the project is made of

    (CSharpCompilation?, string) Read()
    {
        // One from another project's directory has `..` in it, which the compiler takes out wherever a path is read.
        var paths = asked.SourceFiles.Select(f => Path.GetFullPath(f.Path)).Distinct().ToList();
        var trees = new SyntaxTree[paths.Count];
        var missing = new ConcurrentBag<string>();
        Parallel.For(0, paths.Count, i =>
        {
            try { trees[i] = CSharpSyntaxTree.ParseText(Source(paths[i]), asked.ParseOptions, paths[i]); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { missing.Add($"error CS2001: Source file '{paths[i]}' could not be found."); }
        });
        if (!missing.IsEmpty) return (null, string.Join('\n', missing.Order()));
        var references = asked.MetadataReferences.Select(r => References.Of(Path.GetFullPath(r.Reference, directory), r.Properties)).ToList();
        if (!asked.MetadataReferences.Any(r => Path.GetFileName(r.Reference) == Library.File)) references.Add(References.Of(Path.Combine(home, Library.File), default));
        // Warnings and what the project makes of them are left out: the build that is not measured has them.
        var suppressed = asked.CompilationOptions.SpecificDiagnosticOptions.Where(o => o.Value == ReportDiagnostic.Suppress).ToDictionary();
        var options = asked.CompilationOptions
            .WithGeneralDiagnosticOption(ReportDiagnostic.Default).WithSpecificDiagnosticOptions(suppressed).WithWarningLevel(0)
            .WithAssemblyIdentityComparer(DesktopAssemblyIdentityComparer.Default)
            .WithStrongNameProvider(new DesktopStrongNameProvider(asked.KeyFileSearchPaths))
            .WithXmlReferenceResolver(new XmlFileResolver(asked.BaseDirectory))
            .WithSourceReferenceResolver(new SourceFileResolver([], asked.BaseDirectory, asked.PathMap));
        return (CSharpCompilation.Create(asked.CompilationName ?? Path.GetFileNameWithoutExtension(asked.OutputFileName), trees, references, options), "");
    }

    /// <summary>A file's text, read as the compiler reads it: UTF-8 unless its first bytes say otherwise, and the system's own code page where it is not that.</summary>
    SourceText Source(string path)
    {
        using var file = File.OpenRead(path);
        if (asked.Encoding != null) return SourceText.From(file, asked.Encoding, asked.ChecksumAlgorithm);
        try { return SourceText.From(file, new UTF8Encoding(true, throwOnInvalidBytes: true), asked.ChecksumAlgorithm); }
        catch (DecoderFallbackException)
        {
            Encoding.RegisterProvider(CodePagesEncodingProvider.Instance);
            file.Position = 0;
            return SourceText.From(file, OperatingSystem.IsWindows() ? Encoding.GetEncoding(0) : Encoding.GetEncoding(1252), asked.ChecksumAlgorithm);
        }
    }

    /// <summary>The project's own code, and none that a build or a tool wrote.</summary>
    bool IsOwn(SyntaxTree tree)
    {
        var path = tree.FilePath;
        if (!IsUnder(copy, path) || IsUnder(asked.OutputDirectory, path)) return false;
        string[] ends = [".g.cs", ".g.i.cs", ".designer.cs", ".generated.cs"];
        return !ends.Any(e => path.EndsWith(e, StringComparison.OrdinalIgnoreCase)) && !tree.GetRoot().GetLeadingTrivia().ToString().Contains("<auto-generated", StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>The files to measure, each with why it is compiled as it is written where it is: empty where nothing is to be said of that.</summary>
    IEnumerable<(SyntaxTree Tree, string? Left)> Own(CSharpCompilation original)
    {
        // A project with tests can compile files of the code it tests into itself, as links, and test those.
        bool Counts(SyntaxTree tree) => (!isTest || alone || !IsUnder(directory, tree.FilePath)) && IsOwn(tree);
        var excluded = Renderer.Excludes(original.Assembly);
        var tests = isTest ? Tests.List(original).Select(t => t.Path).ToHashSet() : [];
        var intercepted = Generators.Intercepted(original.SyntaxTrees.Where(t => !IsUnder(copy, t.FilePath)));
        foreach (var tree in original.SyntaxTrees.Where(t => Counts(t) && !tests.Contains(t.FilePath)))
            yield return (tree, excluded ? ""
                : intercepted.Contains(Path.GetFileName(tree.FilePath)) ? "a generator replaces calls in the file by their place in it, so it is compiled as it is written"
                : Numbers.Holds(tree.ToString()) ? "the file holds characters that Supercov marks its own with, so it is compiled as it is written"
                : null);
    }

    static bool IsUnder(string directory, string path) => path.StartsWith(Path.TrimEndingDirectorySeparator(directory) + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);

    // ---- probes

    /// <summary>
    /// The project with its probes. A probe the compiler does not accept where it is goes, and the project is compiled again.
    /// Nothing where that has no end, and `broken` where the project itself does not compile.
    /// </summary>
    (CSharpCompilation, Output)? Cover(CSharpCompilation original, List<Piece> pieces, out string? broken)
    {
        broken = null;
        var hooks = isTest ? Hooks.For(original, asked.ParseOptions, home, untold) : [];
        if (hooks.Any(h => h.Name == "MSTest"))
            Parallel.ForEach(pieces, p => p.Current = Hooks.Swap(p.Original, original) ?? p.Original);
        var byTree = pieces.ToDictionary(p => p.Original);
        foreach (var (tree, left) in Own(original))
        {
            var piece = byTree[tree];
            if (left != null) piece.Leave(left);
            else (piece.Map, piece.ToWrite) = (new FileMap(), true);
        }
        for (var round = 1; round <= Rounds; round++)
        {
            Write(original, pieces);
            var compilation = original.RemoveAllSyntaxTrees().AddSyntaxTrees([.. pieces.Select(p => p.Current), .. hooks.Select(h => h.Tree)]);
            var output = new Output(asked, compilation, directory);
            if (output.Result.Success) return (compilation, output);
            var errors = output.Result.Diagnostics.Where(IsError).ToList();
            if (round == 1 && Broken(original, pieces, errors) is { } own) { broken = own; return null; }
            var better = false;
            var byCurrent = pieces.ToDictionary(p => p.Current);
            foreach (var error in errors)
            {
                if (error.Location.SourceTree is not { } tree) continue;
                if (hooks.FirstOrDefault(h => h.Tree == tree) is { Tree: not null } hook)
                {
                    hooks.Remove(hook);
                    untold.Add($"its tests are not told apart, as Supercov's {hook.Name}.cs does not compile in it: {error.GetMessage(CultureInfo.InvariantCulture)}");
                    better = true;
                }
                else if (byCurrent.TryGetValue(tree, out var piece)) better |= Refuse(piece, error);
            }
            if (!better)
            {
                unmeasured.Add($"the project is compiled without probes: {errors[0]}");
                return null;
            }
        }
        unmeasured.Add($"the project is compiled without probes: it still does not compile with those that {Rounds} attempts left");
        return null;
    }

    /// <summary>Writes the files that are to be written, each on its own, and then numbers their probes.</summary>
    void Write(CSharpCompilation original, List<Piece> pieces)
    {
        Parallel.ForEach(pieces.Where(p => p.ToWrite), piece =>
        {
            piece.Map!.Clear();
            try { piece.Text = new Coverage(piece.Original, original.GetSemanticModel(piece.Original), piece.Map).Run(); }
            catch (InsufficientExecutionStackException) { piece.Leave("the file's code is nested too deep to be written again, so it is compiled as it is written"); }
        });
        var measured = pieces.Where(p => p.Map != null).ToList();
        if (measured.Count == 0) return;
        var next = Numbers.First(copy, map + ".numbers", measured.Sum(p => p.Map!.Count));
        foreach (var piece in measured)
        {
            piece.ToWrite |= piece.First != next;
            piece.First = next;
            next += piece.Map!.Count;
        }
        Parallel.ForEach(measured.Where(p => p.ToWrite), piece =>
        {
            var text = piece.Original.GetText();
            piece.Current = piece.Original.WithChangedText(SourceText.From(Numbers.Write(piece.Text, piece.First), text.Encoding ?? Encoding.UTF8, text.ChecksumAlgorithm));
            piece.ToWrite = false;
        });
    }

    /// <summary>The project's own errors, looked for in the files that do not compile with probes.</summary>
    static string? Broken(CSharpCompilation original, List<Piece> pieces, List<Diagnostic> errors)
    {
        var trees = errors.Select(e => e.Location.SourceTree).ToHashSet();
        var suspects = pieces.Where(p => trees.Contains(p.Current)).ToList();
        var own = suspects.Count == 0 ? original.GetDiagnostics().Any(IsError) : suspects.AsParallel().Any(p => original.GetSemanticModel(p.Original).GetDiagnostics().Any(IsError));
        return own ? Say(original.GetDiagnostics()) : null;
    }

    /// <summary>The smallest piece of code around an error that has probes loses them.</summary>
    static bool Refuse(Piece piece, Diagnostic error)
    {
        if (piece.Map == null)
        {
            // Another attribute stands for the project's in it: without it again.
            var swapped = piece.Current != piece.Original;
            piece.Current = piece.Original;
            return swapped;
        }
        for (var n = piece.Current.GetRoot().FindNode(error.Location.SourceSpan, getInnermostNodeForTie: true); n != null; n = n.Parent)
        {
            var probes = Probes(n).Select(p => p - piece.First).Where(p => !piece.Map.Refused.ContainsKey(p)).ToList();
            if (probes.Count == 0) continue;
            foreach (var probe in probes) piece.Map.Refused[probe] = $"{error.Id}: {error.GetMessage(CultureInfo.InvariantCulture)}";
            return piece.ToWrite = true;
        }
        return false;
    }

    /// <summary>The numbers of the probes in a piece of written code.</summary>
    static IEnumerable<int> Probes(SyntaxNode node)
    {
        foreach (var n in node.DescendantNodesAndSelf())
        {
            var first = n switch
            {
                InvocationExpressionSyntax { ArgumentList.Arguments: { Count: > 0 } given } i when i.Expression.ToString() is var called
                    && (called.TrimStart().StartsWith("global::Supercov.S.", StringComparison.Ordinal) || called.EndsWith(".__supercov", StringComparison.Ordinal)) => given[0].Expression,
                ElementAccessExpressionSyntax { ArgumentList.Arguments: [var index] } e when e.Expression.ToString() is var array
                    && (array.StartsWith("__supercov", StringComparison.Ordinal) || array.EndsWith("global::Supercov.S.A()", StringComparison.Ordinal)) => index.Expression,
                _ => null,
            };
            if (first is LiteralExpressionSyntax { Token.Value: int probe }) yield return probe;
        }
    }

    // ---- what the probes stand for

    void Save(List<Piece> pieces, List<(string Type, string Method, string Path, int Line)> tests)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(map)!);
        using var file = File.Create(map);
        using var json = new Utf8JsonWriter(file);
        void Span(TextSpan at) { json.WriteNumber("start", at.Start); json.WriteNumber("end", at.End); }
        void Row(params object?[] values)
        {
            json.WriteStartArray();
            foreach (var value in values)
            {
                if (value is int number) json.WriteNumberValue(number);
                else json.WriteStringValue((string?)value);
            }
            json.WriteEndArray();
        }
        void List<T>(string name, IEnumerable<T> items, Action<T> write)
        {
            json.WriteStartArray(name);
            foreach (var item in items) write(item);
            json.WriteEndArray();
        }
        json.WriteStartObject();
        json.WriteString("project", project);
        json.WriteString("framework", framework);
        json.WriteString("assembly", asked.CompilationName);
        json.WriteBoolean("tests", isTest);
        List("unmeasured", unmeasured, json.WriteStringValue);
        List("untold", untold, json.WriteStringValue);
        List("files", pieces.Where(p => p.Map != null || p.Left != null), piece =>
        {
            var (first, found) = (piece.First, piece.Map ?? new FileMap());
            if (piece.Left is { Length: > 0 } why) found.Limitations[(default, "csharp-file")] = why;
            json.WriteStartObject();
            json.WriteString("path", piece.Original.FilePath);
            List("functions", found.Functions, f => Row(first + f.Key, f.Value.At.Start, f.Value.At.End, f.Value.Name));
            List("statements", found.Statements, s => Row(first + s.Key, s.Value.Start, s.Value.End));
            List("branches", found.Branches.Values, b =>
            {
                json.WriteStartObject();
                json.WriteString("kind", b.Kind);
                Span(b.At);
                if (b.Fallback is int start) json.WriteNumber("fallback", start);
                List("arms", b.Arms, a => Row(first + a.Probe, a.Key, a.Label));
                json.WriteEndObject();
            });
            List("decisions", found.Decisions.Values, d =>
            {
                json.WriteStartObject();
                json.WriteString("kind", d.Kind);
                Span(d.At);
                List("conditions", d.Conditions, c => Row(c.Start, c.End));
                List("ends", d.Ends, e => Row([first + e.Probe, e.Outcome ? 1 : 0, .. e.Values.Cast<object>()]));
                json.WriteEndObject();
            });
            List("limitations", found.Limitations, l =>
            {
                json.WriteStartObject();
                json.WriteString("kind", l.Key.Kind);
                Span(l.Key.At);
                json.WriteString("reason", l.Value);
                json.WriteEndObject();
            });
            json.WriteEndObject();
        });
        List("cases", tests, t => Row(t.Type, t.Method, t.Path, t.Line));
        json.WriteEndObject();
    }
}

/// <summary>What the compiler writes, kept until all of it is known to be good.</summary>
sealed class Output
{
    readonly List<(MemoryStream Content, string Path)> files = [];
    public readonly EmitResult Result;

    public Output(CSharpCommandLineArguments asked, CSharpCompilation compilation, string directory)
    {
        var name = asked.OutputFileName!;
        var embedded = asked.EmitOptions.DebugInformationFormat == DebugInformationFormat.Embedded;
        MemoryStream? File(string? path)
        {
            if (path == null) return null;
            files.Add((new MemoryStream(), Path.GetFullPath(path, directory)));
            return files[^1].Content;
        }
        Stream? Open(string? path) => path == null ? null : System.IO.File.OpenRead(Path.GetFullPath(path, directory));
        using var manifest = asked.NoWin32Manifest ? null : Open(asked.Win32Manifest);
        using var icon = Open(asked.Win32Icon);
        using var resources = asked.Win32ResourceFile != null ? Open(asked.Win32ResourceFile) : compilation.CreateDefaultWin32Resources(true, asked.NoWin32Manifest, manifest, icon);
        var options = asked.EmitOptions
            .WithDebugInformationFormat(embedded ? DebugInformationFormat.Embedded : DebugInformationFormat.PortablePdb)
            .WithOutputNameOverride(name).WithPdbFilePath(asked.GetPdbFilePath(name));
        // Also the assembly that other projects are compiled against, and the documentation: the build expects them.
        Result = compilation.Emit(
            File(asked.GetOutputFilePath(name))!, embedded || !asked.EmitPdb ? null : File(asked.GetPdbFilePath(name)), File(asked.DocumentationPath), resources,
            asked.ManifestResources, options, metadataPEStream: File(asked.OutputRefFilePath));
    }

    /// <summary>The program itself, and what a debugger reads beside it.</summary>
    public void SaveLibrary(string directory)
    {
        foreach (var (content, path) in files.Where((file, at) => at == 0 || file.Path.EndsWith(".pdb", StringComparison.OrdinalIgnoreCase)))
        {
            using var file = File.Create(Path.Combine(directory, Path.GetFileName(path)));
            content.WriteTo(file);
        }
    }

    public void Save()
    {
        foreach (var (content, path) in files)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            using var file = File.Create(path);
            content.WriteTo(file);
        }
    }
}

/// <summary>Libraries that projects are compiled against. Most are the same for each, and are read once.</summary>
static class References
{
    static readonly ConcurrentDictionary<string, (DateTime Written, AssemblyMetadata Library)> Known = [];

    public static MetadataReference Of(string path, MetadataReferenceProperties how)
    {
        var written = File.GetLastWriteTimeUtc(path);
        if (!Known.TryGetValue(path, out var known) || known.Written != written)
        {
            // Read whole: a build may write the file again while the program goes on.
            using var file = Opened(path);
            Known[path] = known = (written, AssemblyMetadata.Create(ModuleMetadata.CreateFromStream(file, System.Reflection.PortableExecutable.PEStreamOptions.PrefetchEntireImage)));
        }
        return known.Library.GetReference(aliases: how.Aliases, embedInteropTypes: how.EmbedInteropTypes, filePath: path);
    }

    /// <summary>The library, once it can be read: on Windows another program (a virus scanner) can hold one that was just written, Supercov's own too.</summary>
    static FileStream Opened(string path)
    {
        for (var until = Environment.TickCount64 + 30_000; ;)
        {
            try { return File.OpenRead(path); }
            catch (IOException error) when (error is not (FileNotFoundException or DirectoryNotFoundException) && Environment.TickCount64 < until) { Thread.Sleep(10); }
        }
    }
}
