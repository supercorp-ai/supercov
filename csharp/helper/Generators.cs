using System.Collections.Immutable;
using System.Diagnostics.CodeAnalysis;
using System.Reflection;
using System.Runtime.Loader;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Diagnostics;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Helper;

/// <summary>Runs a project's source generators, as the compiler would. Its analyzers are left out: they only report.</summary>
static class Generators
{
    static readonly Loader Shared = new();
    static readonly Dictionary<string, (DateTime Written, AnalyzerFileReference Reference)> Known = [];

    public static CSharpCompilation Run(CSharpCommandLineArguments arguments, string directory, CSharpCompilation compilation)
    {
        var generators = new List<ISourceGenerator>();
        foreach (var a in arguments.AnalyzerReferences)
        {
            var path = Path.GetFullPath(a.FilePath, directory);
            var written = File.GetLastWriteTimeUtc(path);
            // A generator built by the same solution can change between two builds.
            if (!Known.TryGetValue(path, out var known) || known.Written != written)
                Known[path] = known = (written, new AnalyzerFileReference(path, known.Reference == null ? Shared : new Loader()));
            generators.AddRange(known.Reference.GetGenerators(LanguageNames.CSharp));
        }
        if (generators.Count == 0) return compilation;
        var configs = AnalyzerConfigSet.Create(arguments.AnalyzerConfigPaths.Where(File.Exists).Select(p => AnalyzerConfig.Parse(File.ReadAllText(p), p)).ToList());
        var driver = CSharpGeneratorDriver.Create(generators, arguments.AdditionalFiles.Select(f => new Extra(Path.GetFullPath(f.Path, directory))), arguments.ParseOptions, new Provider(configs));
        driver.RunGeneratorsAndUpdateCompilation(compilation, out var updated, out var said);
        foreach (var d in said.Where(d => d.Severity == DiagnosticSeverity.Error)) Console.Error.WriteLine(d);
        return (CSharpCompilation)updated;
    }

    sealed class Extra(string path) : AdditionalText
    {
        public override string Path => path;
        public override SourceText? GetText(CancellationToken cancel = default) => File.Exists(path) ? SourceText.From(File.ReadAllText(path), Encoding.UTF8) : null;
    }

    sealed class Settings(ImmutableDictionary<string, string> values) : AnalyzerConfigOptions
    {
        public override bool TryGetValue(string key, [NotNullWhen(true)] out string? value) => values.TryGetValue(key, out value);
        public override IEnumerable<string> Keys => values.Keys;
    }

    sealed class Provider(AnalyzerConfigSet configs) : AnalyzerConfigOptionsProvider
    {
        public override AnalyzerConfigOptions GlobalOptions { get; } = new Settings(configs.GlobalConfigOptions.AnalyzerOptions);
        public override AnalyzerConfigOptions GetOptions(SyntaxTree tree) => new Settings(configs.GetOptionsForSourcePath(tree.FilePath).AnalyzerOptions);
        public override AnalyzerConfigOptions GetOptions(AdditionalText file) => new Settings(configs.GetOptionsForSourcePath(file.Path).AnalyzerOptions);
    }

    /// <summary>One place for each directory, as in the compiler: two packages may bring the same library in two versions.</summary>
    sealed class Loader : IAnalyzerAssemblyLoader
    {
        readonly Dictionary<string, Folder> folders = [];
        public void AddDependencyLocation(string path) { }
        public Assembly LoadFromPath(string path)
        {
            var directory = Path.GetDirectoryName(path)!;
            lock (folders)
            {
                if (!folders.TryGetValue(directory, out var folder)) folders[directory] = folder = new Folder(directory);
                return folder.LoadFromAssemblyPath(path);
            }
        }

        sealed class Folder(string directory) : AssemblyLoadContext(directory)
        {
            protected override Assembly? Load(AssemblyName name)
            {
                if (name.Name!.StartsWith("Microsoft.CodeAnalysis", StringComparison.Ordinal) && name.Name is "Microsoft.CodeAnalysis" or "Microsoft.CodeAnalysis.CSharp") return null;
                try { if (Default.LoadFromAssemblyName(name) is { } shared) return shared; } catch (IOException) { }
                var path = Path.Combine(directory, name.Name + ".dll");
                return File.Exists(path) ? LoadFromAssemblyPath(path) : null;
            }
        }
    }
}
