using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Collections.Immutable;
using System.Diagnostics.CodeAnalysis;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.Loader;
using System.Text;
using System.Threading;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Diagnostics;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>Runs a project's source generators, as the compiler would. Its analyzers are left out: they only report.</summary>
static class Generators
{
    static readonly Loader Shared = new();
    static readonly ConcurrentDictionary<string, (DateTime Written, AnalyzerFileReference Reference)> Known = [];

    public static CSharpCompilation Run(CSharpCommandLineArguments asked, string directory, string copy, CSharpCompilation compilation, out ImmutableArray<Diagnostic> said)
    {
        said = [];
        var generators = new List<ISourceGenerator>();
        foreach (var a in asked.AnalyzerReferences)
        {
            var path = Path.GetFullPath(a.FilePath, directory);
            var written = File.GetLastWriteTimeUtc(path);
            // A generator that the project builds itself can change from one build to the next.
            if (!Known.TryGetValue(path, out var known) || known.Written != written)
                Known[path] = known = (written, new AnalyzerFileReference(path, path.StartsWith(copy, StringComparison.OrdinalIgnoreCase) ? new Loader(fromMemory: true) : Shared));
            generators.AddRange(known.Reference.GetGenerators(LanguageNames.CSharp));
        }
        if (generators.Count == 0) return compilation;
        var configs = AnalyzerConfigSet.Create(asked.AnalyzerConfigPaths.Where(File.Exists).Select(p => AnalyzerConfig.Parse(File.ReadAllText(p), p)).ToList());
        var driver = CSharpGeneratorDriver.Create(generators, asked.AdditionalFiles.Select(f => new Extra(Path.GetFullPath(f.Path, directory))), asked.ParseOptions, new Provider(configs));
        driver.RunGeneratorsAndUpdateCompilation(compilation, out var updated, out said);
        return (CSharpCompilation)updated;
    }

    /// <summary>The names of the files in which generated code replaces calls. It says which by their place in the file, which must stay what it is.</summary>
    public static HashSet<string> Intercepted(IEnumerable<SyntaxTree> generated)
    {
        var names = new HashSet<string>();
        foreach (var attribute in generated.Where(t => t.GetText().ToString().Contains("InterceptsLocation")).SelectMany(t => t.GetRoot().DescendantNodes().OfType<AttributeSyntax>()))
        {
            if (!attribute.Name.ToString().Contains("InterceptsLocation") || attribute.ArgumentList == null) continue;
            foreach (var given in attribute.ArgumentList.Arguments)
            {
                if (given.Expression is not LiteralExpressionSyntax { Token.Value: string value }) continue;
                // A path; or, in base 64, what identifies the file (16 bytes), the place in it (4) and its name.
                var data = new byte[value.Length];
                names.Add(Convert.TryFromBase64String(value, data, out var size) && size > 20 ? Encoding.UTF8.GetString(data, 20, size - 20) : Path.GetFileName(value));
            }
        }
        return names;
    }

    sealed class Extra(string path) : AdditionalText
    {
        readonly Lazy<SourceText?> text = new(() => File.Exists(path) ? SourceText.From(File.ReadAllText(path), Encoding.UTF8) : null);
        public override string Path => path;
        public override SourceText? GetText(CancellationToken cancel = default) => text.Value;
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

    /// <summary>
    /// One place for each directory, as in the compiler: two packages may bring the same library in two versions. A library that
    /// the project builds itself is loaded from memory, so that a build can write it again.
    /// </summary>
    sealed class Loader(bool fromMemory = false) : IAnalyzerAssemblyLoader
    {
        readonly ConcurrentDictionary<string, Folder> folders = [];
        public void AddDependencyLocation(string path) { }
        public Assembly LoadFromPath(string path) => folders.GetOrAdd(Path.GetDirectoryName(path)!, d => new Folder(d, fromMemory)).From(path);

        /// <summary>Named after its directory.</summary>
        sealed class Folder(string name, bool fromMemory) : AssemblyLoadContext(name)
        {
            readonly Dictionary<string, Assembly> loaded = [];

            public Assembly From(string path)
            {
                if (!fromMemory) return LoadFromAssemblyPath(path);
                lock (loaded)
                {
                    if (!loaded.TryGetValue(path, out var assembly)) loaded[path] = assembly = LoadFromStream(new MemoryStream(File.ReadAllBytes(path)));
                    return assembly;
                }
            }

            protected override Assembly? Load(AssemblyName name)
            {
                if (name.Name is "Microsoft.CodeAnalysis" or "Microsoft.CodeAnalysis.CSharp") return null;
                try { if (Default.LoadFromAssemblyName(name) is { } shared) return shared; } catch (IOException) { }
                var path = Path.Combine(Name!, name.Name + ".dll");
                return File.Exists(path) ? From(path) : null;
            }
        }
    }
}
