using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection.Metadata;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>What is compiled into a project's tests, so that its test frameworks tell of each test as it starts and ends.</summary>
static class Hooks
{
    const string MSTest = "Microsoft.VisualStudio.TestTools.UnitTesting";

    /// <summary>The hooks for what the project references, or, in `lost`, why there are none. With `toRun`, each has what runs its framework's tests in this process.</summary>
    public static List<(string Name, SyntaxTree Tree)> For(CSharpCompilation tests, CSharpParseOptions options, string home, List<string> lost, bool toRun = false)
    {
        var hooks = new List<(string Name, SyntaxTree Tree)>();
        INamedTypeSymbol? Type(string name) => tests.GetTypeByMetadataName(name);
        void Add(string name, Func<string, string>? change = null, params string[] symbols)
        {
            if (toRun && name is not ("Tests" or "AspNet") && !name.StartsWith("Run", StringComparison.Ordinal)) Add("Run" + name, null, symbols);
            var path = Path.Combine(home, "hooks", name + ".cs");
            var text = File.ReadAllText(path);
            if (options.LanguageVersion < LanguageVersion.CSharp8) text = text.Replace("#nullable disable", "");
            hooks.Add((name, CSharpSyntaxTree.ParseText(SourceText.From(change?.Invoke(text) ?? text, Encoding.UTF8), options.WithPreprocessorSymbols(options.PreprocessorSymbolNames.Concat(symbols)), path)));
        }

        var newer = Type("Xunit.v3.XunitTestFramework") != null;
        if (newer || Type("Xunit.Sdk.XunitTestFramework") != null)
        {
            if (tests.Assembly.GetAttributes().Any(a => a.AttributeClass?.ToDisplayString() == "Xunit.TestFrameworkAttribute"))
                lost.Add("the project has an xUnit test framework of its own, and its tests are not told apart");
            else if (newer)
            {
                // Version 4 has more to say of an assembly, and keeps the way of version 3 beside it.
                var isLater = Type("Xunit.v3.XunitTestAssembly")!.InstanceConstructors.Any(c => c.Parameters.Any(p => p.Name == "assemblyPath"));
                Add("Xunit3", text => text.Replace("SUPERCOV_MEMBERS", Members(Type("Xunit.v3.IXunitTestCase")!)), isLater ? ["SUPERCOV_XUNIT_4"] : []);
            }
            else Add("Xunit2", text => text.Replace("SUPERCOV_ASSEMBLY", tests.AssemblyName));
        }
        if (Type("NUnit.Framework.Internal.TestExecutionContext") is { } context)
        {
            // NUnit keeps it to itself, so that only the library's own tables tell of it.
            var library = ((AssemblyMetadata)((PortableExecutableReference)tests.GetMetadataReference(context.ContainingAssembly)!).GetMetadata()).GetModules()[0].GetMetadataReader();
            if (!library.PropertyDefinitions.Any(p => library.GetString(library.GetPropertyDefinition(p).Name) == "Listener"))
                lost.Add("Supercov does not know how this version of NUnit tells of tests, and they are not told apart");
            else Add("NUnit", text => text.Replace("SUPERCOV_MEMBERS", Members(Type("NUnit.Framework.Interfaces.ITestListener")!, "TestStarted", "TestFinished")));
        }
        if (Type($"{MSTest}.TestMethodAttribute") is { } attribute)
        {
            var symbols = new List<string>();
            // Before version 4 it is there, but MSTest keeps it to itself.
            if (attribute.GetMembers("ExecuteAsync").Any(m => m.DeclaredAccessibility == Accessibility.Public)) symbols.Add("SUPERCOV_MSTEST_ASYNC");
            if (Type($"{MSTest}.GlobalTestInitializeAttribute") != null) symbols.Add("SUPERCOV_MSTEST_GLOBAL");
            Add("MSTest", text => text.Replace("SUPERCOV_CONSTRUCTORS", Constructors(attribute)), [.. symbols]);
        }
        if (hooks.Count == 0)
        {
            if (lost.Count == 0) lost.Add("the project uses no test framework that Supercov knows (xUnit, NUnit, MSTest), and its tests are not told apart");
            return hooks;
        }
        if (options.LanguageVersion >= LanguageVersion.CSharp9 && Type("System.Runtime.CompilerServices.ModuleInitializerAttribute") != null
            && Type("Microsoft.AspNetCore.TestHost.TestServer")?.GetMembers("PreserveExecutionContext").Any() == true) Add("AspNet");
        Add("Tests");
        return hooks;
    }

    /// <summary>The constructors of MSTest's attribute, which differ from version to version, for one that extends it.</summary>
    static string Constructors(INamedTypeSymbol attribute)
    {
        static string Parameter(IParameterSymbol p) =>
            string.Concat(p.GetAttributes().Where(a => a.AttributeClass!.Name.StartsWith("Caller", StringComparison.Ordinal)).Select(a => $"[global::{a.AttributeClass}] "))
            + $"{p.Type.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)} {p.Name}" + (p.HasExplicitDefaultValue ? " = " + SymbolDisplay.FormatPrimitive(p.ExplicitDefaultValue!, true, false) : "");
        return string.Join(' ', attribute.InstanceConstructors.Where(c => c.DeclaredAccessibility == Accessibility.Public)
            .Select(c => $"public TestAttribute({string.Join(", ", c.Parameters.Select(Parameter))}) : base({string.Join(", ", c.Parameters.Select(p => p.Name))}) {{ }}"));
    }

    /// <summary>
    /// What a framework asks of a class, which differs from version to version, handed on to `inner`: all but what the hook has
    /// itself. xUnit's `PreInvoke` tells on a test case's flow that it starts.
    /// </summary>
    static string Members(INamedTypeSymbol of, params string[] own)
    {
        static string Name(ISymbol type) => type.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat);
        var written = new List<string>();
        foreach (var part in of.AllInterfaces.Prepend(of))
            foreach (var member in part.GetMembers().Where(m => !own.Contains(m.Name)))
            {
                var (owner, inner) = (Name(part), $"(({Name(part)})inner).{member.Name}");
                if (member is IPropertySymbol property) written.Add($"{Name(property.Type)} {owner}.{property.Name} {{ get {{ return {inner}; }} }}");
                else if (member is IMethodSymbol { MethodKind: MethodKind.Ordinary } method)
                    written.Add($"{Name(method.ReturnType)} {owner}.{method.Name}({string.Join(", ", method.Parameters.Select(p => $"{Name(p.Type)} {p.Name}"))}) {{ {(method.Name == "PreInvoke" ? "Supercov.S.Apart(); " : "")}{(method.ReturnsVoid ? "" : "return ")}{inner}({string.Join(", ", method.Parameters.Select(p => p.Name))}); }}");
            }
        return string.Join("\n        ", written);
    }

    /// <summary>The file with Supercov's attribute wherever MSTest's own says that a method is a test.</summary>
    public static SyntaxTree? Swap(SyntaxTree tree, CSharpCompilation tests)
    {
        var changes = new List<TextChange>();
        foreach (var a in tree.GetRoot().DescendantNodes(n => n is not BlockSyntax and not ExpressionSyntax).OfType<AttributeSyntax>())
            if (a.Name.ToString().Split('.', ':')[^1] is "TestMethod" or "TestMethodAttribute" or "DataTestMethod" or "DataTestMethodAttribute"
                && tests.GetSemanticModel(tree).GetSymbolInfo(a).Symbol?.ContainingType.ContainingNamespace.ToDisplayString() == MSTest) changes.Add(new TextChange(a.Name.Span, "global::SupercovHooks.Test"));
        return changes.Count == 0 ? null : tree.WithChangedText(tree.GetText().WithChanges(changes));
    }
}

/// <summary>Where a project's tests are written.</summary>
static class Tests
{
    static readonly string[] Attributes = ["Xunit.FactAttribute", "NUnit.Framework.NUnitAttribute", "Microsoft.VisualStudio.TestTools.UnitTesting.TestMethodAttribute"];

    /// <summary>For each class with tests, those it has itself and those it inherits: the class as .NET names it, the method, its file and its line.</summary>
    public static List<(string Type, string Method, string Path, int Line)> List(CSharpCompilation compilation)
    {
        var tests = new List<(string, string, string, int)>();
        foreach (var type in Types(compilation.Assembly.GlobalNamespace).Where(t => t.TypeKind == TypeKind.Class && !(t.IsAbstract && !t.IsStatic)))
            for (var owner = type; owner != null; owner = owner.BaseType)
                foreach (var method in owner.GetMembers().OfType<IMethodSymbol>().Where(IsTest))
                {
                    // One that another assembly has is where the class that inherits it is.
                    var at = method.Locations.Concat(type.Locations).First(l => l.IsInSource).GetLineSpan();
                    tests.Add((Name(type), method.Name, at.Path, at.StartLinePosition.Line + 1));
                }
        return tests;
    }

    static bool IsTest(IMethodSymbol method) => method.MethodKind == MethodKind.Ordinary && method.GetAttributes().Any(a =>
    {
        for (var kind = a.AttributeClass; kind != null; kind = kind.BaseType) if (Attributes.Contains(kind.ToDisplayString())) return true;
        return false;
    });

    static IEnumerable<INamedTypeSymbol> Types(INamespaceOrTypeSymbol of)
    {
        foreach (var member in of.GetMembers().OfType<INamespaceOrTypeSymbol>())
        {
            if (member is INamedTypeSymbol type) yield return type;
            foreach (var inner in Types(member)) yield return inner;
        }
    }

    static string Name(INamedTypeSymbol type) =>
        type.ContainingType != null ? $"{Name(type.ContainingType)}+{type.MetadataName}"
        : type.ContainingNamespace.IsGlobalNamespace ? type.MetadataName : $"{type.ContainingNamespace.ToDisplayString()}.{type.MetadataName}";
}
