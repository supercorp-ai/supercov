// Built only in the benchmark, after timing, with the compiler sources and
// Roslyn references that the measured run used. A short name such as "left"
// or "empty" cannot tell us what source the compiler actually substituted.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.Loader;
using System.Text.Json;

namespace Supercov.Compiler;

static class Export
{
    static void Main(string[] args)
    {
        var roslyn = args[0];
        AssemblyLoadContext.Default.Resolving += (context, name) =>
        {
            var path = Path.Combine(roslyn, name.Name + ".dll");
            return File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
        };
        using var output = File.CreateText(args[3]);
        foreach (var path in args.Skip(4))
        {
            using var asked = JsonDocument.Parse(File.ReadAllBytes(path));
            var request = asked.RootElement.GetProperty("request").Deserialize<List<string>>()!;
            new Compile(args[1], args[2], request).WriteEdits(output);
        }
    }
}

sealed partial class Compile
{
    public void WriteEdits(TextWriter output)
    {
        var (original, why) = Project();
        if (original == null) throw new InvalidOperationException(why);
        foreach (var (tree, left) in Own(original))
        {
            if (left != null) continue;
            var file = Path.GetRelativePath(copy, tree.FilePath);
            foreach (var change in Finder.Find(tree, original.GetSemanticModel(tree)))
            {
                var place = tree.GetLineSpan(change.Node.Span);
                var a = place.StartLinePosition;
                var b = place.EndLinePosition;
                var id = $"{file}:{a.Line + 1}:{a.Character + 1}-{b.Line + 1}:{b.Character + 1}:{change.Mutator}:{change.Replacement}";
                output.WriteLine(JsonSerializer.Serialize(new
                {
                    id, original = change.Node.ToString(), replacement = change.Text,
                    project = Path.GetRelativePath(copy, Path.GetFullPath(project, directory)), framework,
                }));
            }
        }
    }
}
