using System;
using System.IO;
using System.Linq;
using System.Reflection;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;

namespace Supercov.Compiler;

/// <summary>The library that instrumented code calls, built once for every framework.</summary>
static class Library
{
    public const string File = "Supercov.Runtime.dll";

    /// <summary>Builds what runs a project's tests with one mutant after another, against the framework that the project is built for.</summary>
    public static (int Code, string Said) Worker(string home, string to, CSharpCompilation tests)
    {
        var path = Path.Combine(home, "worker", "Worker.cs");
        var worker = CSharpCompilation.Create(
            "supercov-worker", [CSharpSyntaxTree.ParseText(System.IO.File.ReadAllText(path), new CSharpParseOptions(LanguageVersion.CSharp12), path)], tests.References,
            new CSharpCompilationOptions(OutputKind.ConsoleApplication, optimizationLevel: OptimizationLevel.Release, nullableContextOptions: NullableContextOptions.Enable, warningLevel: 0));
        using var file = System.IO.File.Create(Path.Combine(to, "supercov-worker.dll"));
        var result = worker.Emit(file);
        return result.Success ? (0, "") : (1, "what runs its tests does not compile: " + string.Join('\n', result.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error).Take(4)));
    }

    /// <summary>Builds it where it is not there: 0, or 1 and why it could not be.</summary>
    public static (int Code, string Said) Build(string home)
    {
        var path = Path.Combine(home, File);
        if (System.IO.File.Exists(path)) return (0, "");
        SyntaxTree Source(string name) => CSharpSyntaxTree.ParseText(System.IO.File.ReadAllText(Path.Combine(home, "runtime", name)));
        // With the key of the real one, which every framework has: what the library asks for by name and key is found there.
        var real = AssemblyName.GetAssemblyName(Path.Combine(Path.GetDirectoryName(typeof(object).Assembly.Location)!, "netstandard.dll"));
        var standard = CSharpCompilation.Create(
            "netstandard", [Source("Netstandard.cs")],
            options: new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, cryptoPublicKey: [.. real.GetPublicKey()!], publicSign: true));
        var library = CSharpCompilation.Create(
            Path.GetFileNameWithoutExtension(File), [Source("Supercov.cs")], [standard.ToMetadataReference()],
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, optimizationLevel: OptimizationLevel.Release, deterministic: true));
        using var built = new MemoryStream();
        var result = library.Emit(built);
        if (!result.Success) return (1, string.Join('\n', result.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error)));
        // Another run of the project may build it at the same time, and a project never finds half of it.
        var mine = $"{path}.{Environment.ProcessId}";
        System.IO.File.WriteAllBytes(mine, built.ToArray());
        try { System.IO.File.Move(mine, path); }
        catch (IOException) when (System.IO.File.Exists(path)) { System.IO.File.Delete(mine); }
        return (0, "");
    }
}
