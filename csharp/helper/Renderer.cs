using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Helper;

/// <summary>
/// Turns a syntax tree back into text, with some nodes replaced. What is inserted never adds a line, so every line keeps its number.
/// Every rendered node starts with its own leading trivia and ends with its own trailing trivia.
/// </summary>
abstract class Renderer(SyntaxTree tree, SemanticModel model)
{
    protected const string S = "global::Supercov.S.";
    protected readonly SyntaxTree Tree = tree;
    protected readonly SemanticModel Model = model;
    protected readonly SourceText Text = tree.GetText();
    /// <summary>Above zero, tokens are joined by single spaces on one line.</summary>
    protected int Flat;
    /// <summary>Above zero, nothing is replaced.</summary>
    protected int Off;
    readonly HashSet<int> semicolons = [];

    public string Run() => Render(Tree.GetRoot());

    protected abstract string? Special(SyntaxNode n);

    protected string Render(SyntaxNode n) => (Off > 0 ? null : Special(n)) ?? Plain(n);

    protected string Quiet(SyntaxNode n)
    {
        Off++;
        try { return Plain(n); }
        finally { Off--; }
    }

    protected string Plain(SyntaxNode n)
    {
        if (Off > 0 && Flat == 0) return n.ToFullString();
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

    static string OneLine(SyntaxToken t)
    {
        var s = t.Text;
        if (!s.Contains('\n')) return s;
        return t.Value is string v && t.Kind() is SyntaxKind.StringLiteralToken or SyntaxKind.MultiLineRawStringLiteralToken
            ? SymbolDisplay.FormatLiteral((string)t.Value!, true) : s;
    }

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

    protected static string Lines(string s) => new('\n', s.Count(c => c == '\n'));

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

    protected static string? TypeName(ITypeSymbol? t)
    {
        if (t is null or IErrorTypeSymbol or IPointerTypeSymbol or IFunctionPointerTypeSymbol || t.IsRefLikeType || t.IsAnonymousType) return null;
        return t.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat);
    }

    protected static bool Has(SyntaxTokenList modifiers, SyntaxKind kind) => modifiers.Any(kind);

    protected static bool IsConst(SyntaxNode n) => n switch
    {
        FieldDeclarationSyntax f => Has(f.Modifiers, SyntaxKind.ConstKeyword),
        LocalDeclarationStatementSyntax l => l.IsConst,
        _ => false,
    };

    /// <summary>Attributes, default parameter values, enum values and constants have no code that runs.</summary>
    protected static bool HasNoCode(SyntaxNode n) =>
        n is AttributeListSyntax or ParameterListSyntax or BracketedParameterListSyntax or EnumDeclarationSyntax or UsingDirectiveSyntax || IsConst(n);

    protected static bool IsExcluded(SyntaxNode n)
    {
        var lists = n switch
        {
            MemberDeclarationSyntax m => m.AttributeLists,
            AccessorDeclarationSyntax a => a.AttributeLists,
            LocalFunctionStatementSyntax l => l.AttributeLists,
            _ => default,
        };
        foreach (var list in lists)
            foreach (var a in list.Attributes)
                if (a.Name.ToString().Split('.')[^1] is "ExcludeFromCodeCoverage" or "ExcludeFromCodeCoverageAttribute") return true;
        return false;
    }

    protected static bool Declares(SyntaxNode n) =>
        n.DescendantNodesAndSelf(x => x is not AnonymousFunctionExpressionSyntax and not SwitchExpressionArmSyntax).Any(x => x is SingleVariableDesignationSyntax);
}
