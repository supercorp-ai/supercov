using System;
using System.Collections.Generic;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>
/// Turns a syntax tree back into text, with some nodes replaced. What is inserted never adds a line, so every line keeps its
/// number. Every rendered node starts with its own leading trivia and ends with its own trailing trivia.
/// </summary>
abstract class Renderer(SyntaxTree tree, SemanticModel model)
{
    protected const string S = "global::Supercov.S.";
    protected readonly SemanticModel Model = model;
    protected readonly SourceText Text = tree.GetText();
    /// <summary>Above zero, tokens are joined by single spaces on one line.</summary>
    protected int Flat;
    /// <summary>Above zero, nothing is replaced.</summary>
    int off;
    readonly HashSet<int> semicolons = [];

    public string Run() => Render(tree.GetRoot());

    protected abstract string? Special(SyntaxNode n);

    protected string Render(SyntaxNode n)
    {
        // Code nested deeper than the stack reaches is left as it is: the caller sees to that.
        RuntimeHelpers.EnsureSufficientExecutionStack();
        return (off > 0 ? null : Special(n)) ?? Plain(n);
    }

    protected string Quiet(SyntaxNode n)
    {
        off++;
        try { return Plain(n); }
        finally { off--; }
    }

    protected string Plain(SyntaxNode n)
    {
        if (off > 0 && Flat == 0) return n.ToFullString();
        if (Flat > 0 && n is InterpolatedStringExpressionSyntax s) return Interpolated(s);
        var b = new StringBuilder();
        foreach (var c in n.ChildNodesAndTokens())
            b.Append(c.IsNode ? Render(c.AsNode()!) : Token(c.AsToken()));
        return b.ToString();
    }

    /// <summary>The semicolon after an expression body that became a block.</summary>
    protected void DropSemicolon(SyntaxNode owner)
    {
        foreach (var c in owner.ChildTokens())
            if (c.IsKind(SyntaxKind.SemicolonToken)) semicolons.Add(c.SpanStart);
    }

    protected string Token(SyntaxToken t)
    {
        if (t.IsKind(SyntaxKind.SemicolonToken) && semicolons.Contains(t.SpanStart))
            return Flat > 0 ? "" : t.LeadingTrivia.ToFullString() + t.TrailingTrivia.ToFullString();
        if (Flat == 0) return t.ToFullString();
        return t.Text.Length == 0 ? "" : " " + OneLine(t);
    }

    static string OneLine(SyntaxToken t) =>
        t.Text.Contains('\n') && t.Value is string value && t.Kind() is SyntaxKind.StringLiteralToken or SyntaxKind.MultiLineRawStringLiteralToken
            ? SymbolDisplay.FormatLiteral(value, true) : t.Text;

    string Interpolated(InterpolatedStringExpressionSyntax s)
    {
        var b = new StringBuilder(" ").Append(s.StringStartToken.Text);
        foreach (var c in s.Contents)
            b.Append(c is InterpolationSyntax i ? Hole(i) : c.ToString());
        return b.Append(s.StringEndToken.Text).ToString();
    }

    protected string Hole(InterpolationSyntax i)
    {
        var plain = Quiet(i.Expression);
        var text = Render(i.Expression);
        // A hole ends at the first colon outside parentheses.
        if (text != plain) text = Lead(i.Expression) + "(" + Strip(i.Expression, text) + ")" + Trail(i.Expression);
        return i.OpenBraceToken.Text + text + i.AlignmentClause?.ToFullString() + i.FormatClause?.ToFullString() + i.CloseBraceToken.Text;
    }

    protected string Lead(SyntaxNode n) => Flat > 0 ? "" : Text.ToString(TextSpan.FromBounds(n.FullSpan.Start, n.SpanStart));
    protected string Trail(SyntaxNode n) => Flat > 0 ? "" : Text.ToString(TextSpan.FromBounds(n.Span.End, n.FullSpan.End));
    protected string Lead(SyntaxToken t) => Flat > 0 ? "" : t.LeadingTrivia.ToFullString();
    protected string Trail(SyntaxToken t) => Flat > 0 ? "" : t.TrailingTrivia.ToFullString();

    protected string Strip(SyntaxNode n, string s)
    {
        if (Flat > 0) return s;
        var lead = n.SpanStart - n.FullSpan.Start;
        return s.Substring(lead, s.Length - lead - (n.FullSpan.End - n.Span.End));
    }

    protected string Core(SyntaxNode n) => Strip(n, Render(n));

    protected static int Lines(string s) => s.Count(c => c == '\n');

    protected static bool Returns(IMethodSymbol m) => !m.ReturnsVoid && !(m.IsAsync && m.ReturnType is INamedTypeSymbol { Arity: 0 });

    protected IMethodSymbol? Owner(SyntaxNode? n) => n switch
    {
        BasePropertyDeclarationSyntax p => (Model.GetDeclaredSymbol(p) as IPropertySymbol)?.GetMethod,
        AnonymousFunctionExpressionSyntax f => Model.GetSymbolInfo(f).Symbol as IMethodSymbol,
        null => null,
        _ => Model.GetDeclaredSymbol(n) as IMethodSymbol,
    };

    protected static bool IsFunction(SyntaxNode? n) => n is BaseMethodDeclarationSyntax or AccessorDeclarationSyntax or LocalFunctionStatementSyntax or AnonymousFunctionExpressionSyntax;

    /// <summary>The code becomes data for a query provider: it must keep its shape.</summary>
    protected bool IsExpressionTree(SyntaxNode n)
    {
        if (n is AnonymousFunctionExpressionSyntax f)
            return Model.GetTypeInfo(f).ConvertedType is { Name: "Expression" or "LambdaExpression" } t && t.ContainingNamespace?.ToDisplayString() == "System.Linq.Expressions";
        if (n is QueryExpressionSyntax q)
            return Model.GetTypeInfo(q.FromClause.Expression).Type is { } s && (s.Name == "IQueryable" || s.AllInterfaces.Any(i => i.Name == "IQueryable"));
        return false;
    }

    /// <summary>Whether a generic method can take a value of the type.</summary>
    protected static bool IsPassable(ITypeSymbol? t) =>
        t is not (null or IErrorTypeSymbol or IPointerTypeSymbol or IFunctionPointerTypeSymbol) && !t.IsRefLikeType && t.SpecialType != SpecialType.System_Void;

    // A call that is given a dynamic value is looked up as the program runs: it is given an object, and what it returns is dynamic again.
    protected static string Passed(ITypeSymbol t, string value) => t is IDynamicTypeSymbol ? $"(object)({value})" : value;
    protected static string Returned(ITypeSymbol t, string call) => t is IDynamicTypeSymbol ? $"((dynamic){call})" : call;

    /// <summary>The type as an argument of a generic method; nothing where it has no name to write, and the compiler has to find out.</summary>
    protected static string Argument(ITypeSymbol t) => t is IDynamicTypeSymbol ? "<object>" : IsNamed(t) ? $"<{t.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)}>" : "";

    static bool IsNamed(ITypeSymbol t) => t switch
    {
        IArrayTypeSymbol a => IsNamed(a.ElementType),
        INamedTypeSymbol n => !n.IsAnonymousType && !n.IsFileLocal && n.TypeArguments.All(IsNamed) && (n.ContainingType == null || IsNamed(n.ContainingType)),
        _ => true,
    };

    protected static bool IsConst(SyntaxNode n) => n switch
    {
        FieldDeclarationSyntax f => f.Modifiers.Any(SyntaxKind.ConstKeyword),
        LocalDeclarationStatementSyntax l => l.IsConst,
        _ => false,
    };

    /// <summary>Attributes, default parameter values, enum values and constants have no code that runs.</summary>
    public static bool HasNoCode(SyntaxNode n) =>
        n is AttributeListSyntax or ParameterListSyntax or BracketedParameterListSyntax or EnumDeclarationSyntax or UsingDirectiveSyntax || IsConst(n);

    protected static SyntaxList<AttributeListSyntax> Attributes(SyntaxNode n) => n switch
    {
        MemberDeclarationSyntax m => m.AttributeLists,
        AccessorDeclarationSyntax a => a.AttributeLists,
        LocalFunctionStatementSyntax l => l.AttributeLists,
        _ => default,
    };

    /// <summary>Whether `[ExcludeFromCodeCoverage]` is on it, or on another part of the same type.</summary>
    public static bool IsExcluded(SyntaxNode n, SemanticModel model) =>
        Attributes(n) is { Count: > 0 } lists && lists.Any(l => l.Attributes.Any(a => a.Name.ToString().Split('.')[^1] is "ExcludeFromCodeCoverage" or "ExcludeFromCodeCoverageAttribute"))
        || n is TypeDeclarationSyntax t && t.Modifiers.Any(SyntaxKind.PartialKeyword) && model.GetDeclaredSymbol(t) is { } type && Excludes(type);

    public static bool Excludes(ISymbol symbol) => symbol.GetAttributes().Any(a => a.AttributeClass?.Name == "ExcludeFromCodeCoverageAttribute");

    protected static bool Declares(SyntaxNode n) =>
        n.DescendantNodesAndSelf(x => x is not AnonymousFunctionExpressionSyntax and not SwitchExpressionArmSyntax).Any(x => x is SingleVariableDesignationSyntax);

    /// <summary>A parameter that receives an argument's source text must still receive the original text.</summary>
    protected string? Captured(InvocationExpressionSyntax i)
    {
        if (Model.GetSymbolInfo(i).Symbol is not IMethodSymbol m) return null;
        var full = m.ReducedFrom ?? m;
        string? more = null;
        foreach (var p in m.Parameters)
        {
            var a = p.GetAttributes().FirstOrDefault(x => x.AttributeClass?.Name == "CallerArgumentExpressionAttribute");
            if (a == null || a.ConstructorArguments.Length == 0 || a.ConstructorArguments[0].Value is not string about) continue;
            ExpressionSyntax? Given(string name, int position)
            {
                foreach (var x in i.ArgumentList.Arguments) if (x.NameColon?.Name.Identifier.ValueText == name) return x.Expression;
                return position < i.ArgumentList.Arguments.Count && i.ArgumentList.Arguments[position].NameColon == null ? i.ArgumentList.Arguments[position].Expression : null;
            }
            if (Given(p.Name, p.Ordinal) != null) continue;
            var target = m.Parameters.FirstOrDefault(x => x.Name == about);
            var e = target != null ? Given(about, target.Ordinal)
                : m.ReducedFrom != null && full.Parameters[0].Name == about && i.Expression is MemberAccessExpressionSyntax r ? r.Expression : null;
            if (e != null) more += $", {p.Name}: {SymbolDisplay.FormatLiteral(e.ToString(), true)}";
        }
        if (more == null) return null;
        var l = i.ArgumentList;
        var text = new StringBuilder(Render(i.Expression)).Append(Token(l.OpenParenToken));
        foreach (var c in l.Arguments.GetWithSeparators()) text.Append(c.IsNode ? Render(c.AsNode()!) : Token(c.AsToken()));
        return text.Append(Lead(l.CloseParenToken)).Append(l.Arguments.Count == 0 ? more[2..] : more).Append(')').Append(Trail(l.CloseParenToken)).ToString();
    }
}
