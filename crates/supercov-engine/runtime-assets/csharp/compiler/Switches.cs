using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>Every mutant in one build, each behind a switch read at run time.</summary>
sealed class Switches : Renderer
{
    readonly List<Mutant> all;
    readonly Dictionary<SyntaxNode, List<Mutant>> at = [];
    Mutant? copy;

    public Switches(SyntaxTree tree, SemanticModel model, IEnumerable<Mutant> mutants) : base(tree, model)
    {
        all = mutants.Where(m => m.Dropped == null).ToList();
        foreach (var m in all)
        {
            while (m.Level < 3 && (m.Host = HostOf(m, m.Level)) == null) m.Level++;
            if (m.Host == null) { m.Dropped = "no place for a switch"; continue; }
            if (!at.TryGetValue(m.Host, out var list)) at[m.Host] = list = [];
            list.Add(m);
        }
        all.RemoveAll(m => m.Dropped != null);
    }

    // ---- where a mutant can be switched

    SyntaxNode? HostOf(Mutant m, int level)
    {
        if (m.Node is BlockSyntax) return level == 1 ? m.Node : null;
        if (level == 0)
        {
            for (SyntaxNode? a = m.Node; a is not (null or StatementSyntax or MemberDeclarationSyntax or AccessorDeclarationSyntax); a = a.Parent)
                if (a is ExpressionSyntax e && IsSwitchable(e) && !Declares(e) && !IsData(e)) return e;
            return null;
        }
        SyntaxNode? s = m.Node;
        while (s is not (null or StatementSyntax or ArrowExpressionClauseSyntax or MemberDeclarationSyntax)) s = s.Parent;
        if (s is null or MemberDeclarationSyntax and not GlobalStatementSyntax) return null;
        if (level == 1) return s is ArrowExpressionClauseSyntax ? s : s is LocalDeclarationStatementSyntax or LocalFunctionStatementSyntax or BlockSyntax || Leaks((StatementSyntax)s) ? null : s;
        if (level > 2 || s is ArrowExpressionClauseSyntax) return null;
        for (var a = s.Parent; a != null; a = a.Parent)
        {
            if (a is BlockSyntax) return a;
            if (a is SwitchStatementSyntax w && !Leaks(w)) return w;
            if (a is ArrowExpressionClauseSyntax) return a;
            if (a is MemberDeclarationSyntax) return null;
        }
        return null;
    }

    /// <summary>Whether it is part of what a query provider reads, which a choice would change: the choice is made around the whole.</summary>
    bool IsData(SyntaxNode n) => n.Ancestors().TakeWhile(a => a is not MemberDeclarationSyntax).Any(IsExpressionTree);

    /// <summary>Whether a variable declared in the statement's expressions is used after it.</summary>
    static bool Leaks(StatementSyntax s)
    {
        if (s.Parent is not (BlockSyntax or SwitchSectionSyntax)) return false;
        var names = s.DescendantNodes(x => x is not (AnonymousFunctionExpressionSyntax or BlockSyntax)).OfType<SingleVariableDesignationSyntax>().Select(d => d.Identifier.ValueText).ToHashSet();
        return names.Count > 0 && s.Parent.DescendantNodes().OfType<IdentifierNameSyntax>().Any(i => i.SpanStart >= s.Span.End && names.Contains(i.Identifier.ValueText));
    }

    bool IsSwitchable(ExpressionSyntax e)
    {
        switch (e.Parent)
        {
            case ExpressionStatementSyntax or InvocationExpressionSyntax or RefExpressionSyntax or PatternSyntax or AttributeArgumentSyntax or CaseSwitchLabelSyntax or InterpolationAlignmentClauseSyntax: return false;
            case ForStatementSyntax f when f.Condition != e: return false;
            case MemberAccessExpressionSyntax a when a.Name == e: return false;
            case AssignmentExpressionSyntax a when a.Left == e: return false;
            case PrefixUnaryExpressionSyntax u when u.Kind() is SyntaxKind.PreIncrementExpression or SyntaxKind.PreDecrementExpression or SyntaxKind.AddressOfExpression: return false;
            case PostfixUnaryExpressionSyntax u when !u.IsKind(SyntaxKind.SuppressNullableWarningExpression): return false;
            case ArgumentSyntax g when !g.RefKindKeyword.IsKind(SyntaxKind.None) || g.Parent?.Parent is InvocationExpressionSyntax { Expression: IdentifierNameSyntax { Identifier.ValueText: "nameof" } }: return false;
            case ConditionalAccessExpressionSyntax c when c.WhenNotNull == e: return false;
            case AnonymousFunctionExpressionSyntax f when Owner(f) is not { } m || !Returns(m): return false;
            case ArrowExpressionClauseSyntax a when Owner(a.Parent) is not { } m || !Returns(m): return false;
        }
        if (e is InitializerExpressionSyntax or ThrowExpressionSyntax or RefExpressionSyntax or DeclarationExpressionSyntax or BaseExpressionSyntax or MemberBindingExpressionSyntax or ElementBindingExpressionSyntax or ImplicitElementAccessSyntax) return false;
        if (e is AssignmentExpressionSyntax && e.Parent is InitializerExpressionSyntax) return false;
        // Part of `a?.b.c`: it starts with a binding that belongs to something outside.
        foreach (var b in e.DescendantNodesAndSelf())
            if (b is MemberBindingExpressionSyntax or ElementBindingExpressionSyntax)
            {
                var owner = b.Ancestors().OfType<ConditionalAccessExpressionSyntax>().FirstOrDefault(c => c.WhenNotNull.Span.Contains(b.Span));
                if (owner == null || !e.Span.Contains(owner.Span)) return false;
            }
        return Model.GetTypeInfo(e).Type?.SpecialType != SpecialType.System_Void;
    }

    // ---- rendering

    static string On(Mutant m) => $"{S}M({m.Number})";

    protected override string? Special(SyntaxNode n)
    {
        if (n is StatementSyntax s and not BlockSyntax && IsLoopBody(s)) return Lead(s) + $"{{ {S}L(); " + Strip(s, Changed(s) ?? Plain(s)) + " }" + Trail(s);
        return Changed(n);
    }

    string? Changed(SyntaxNode n)
    {
        if (copy != null && n == copy.Node && n is not BlockSyntax) return " " + Replacement(copy);
        if ((HasNoCode(n) || IsExcluded(n, Model))) return Quiet(n);
        return Hosted(n) ?? Node(n);
    }

    static bool IsLoopBody(StatementSyntax s) => s.Parent switch
    {
        ForStatementSyntax x => x.Statement == s,
        CommonForEachStatementSyntax x => x.Statement == s,
        WhileStatementSyntax x => x.Statement == s,
        DoStatementSyntax x => x.Statement == s,
        _ => false,
    };

    static string Replacement(Mutant m) => m.Node switch
    {
        BinaryExpressionSyntax or ConditionalExpressionSyntax or IsPatternExpressionSyntax or CheckedExpressionSyntax or BinaryPatternSyntax or RelationalPatternSyntax => "(" + m.Text + ")",
        PrefixUnaryExpressionSyntax u when u.Kind() is not (SyntaxKind.PreIncrementExpression or SyntaxKind.PreDecrementExpression) => "(" + m.Text + ")",
        _ => m.Text,
    };

    string Copied(SyntaxNode host, Mutant m, Func<string> render)
    {
        if (host == m.Node) return m.Removes ? "" : " " + Replacement(m);
        Flat++;
        copy = m;
        try { return render(); }
        finally { copy = null; Flat--; }
    }

    string? Hosted(SyntaxNode n)
    {
        if (copy != null || !at.TryGetValue(n, out var list)) return null;
        switch (n)
        {
            case ExpressionSyntax e:
            {
                var b = new StringBuilder(Lead(e)).Append('(');
                foreach (var m in list) b.Append($"{On(m)} ? ({Copied(e, m, () => Render(e))}) : ");
                return b.Append('(').Append(Strip(e, Node(e) ?? Plain(e))).Append("))").Append(Trail(e)).ToString();
            }
            case StatementSyntax s and not BlockSyntax:
            {
                var b = new StringBuilder(Lead(s)).Append("{ ");
                foreach (var m in list) b.Append($"if ({On(m)}) {{{Copied(s, m, () => Node(s) ?? Plain(s))} }} else ");
                return b.Append("{ ").Append(Strip(s, Node(s) ?? Plain(s))).Append(" } }").Append(Trail(s)).ToString();
            }
        }
        return null;
    }

    string? Node(SyntaxNode n)
    {
        switch (n)
        {
            case BlockSyntax b: return Block(b);
            case ArrowExpressionClauseSyntax a: return Arrow(a);
            case InterpolationSyntax i: return Hole(i);
            case VariableDeclaratorSyntax { Initializer: null, Parent.Parent: LocalDeclarationStatementSyntax l } v when !l.UsingKeyword.IsKind(SyntaxKind.UsingKeyword):
                return Model.GetDeclaredSymbol(v) is ILocalSymbol { Type.IsRefLikeType: false, IsRef: false } ? Lead(v) + Strip(v, Plain(v)) + " = default" + Trail(v) : null;
            case EqualsValueClauseSyntax e: return StaticValue(e);
            case InvocationExpressionSyntax i: return Captured(i);
        }
        return null;
    }

    string Statements(BlockSyntax b)
    {
        var t = new StringBuilder();
        foreach (var s in b.Statements) t.Append(Render(s));
        return t.ToString();
    }

    string Block(BlockSyntax b)
    {
        var (head, tail) = ("", "");
        if (IsLoopBody(b)) head = $" {S}L();";
        if (IsFunction(b.Parent))
        {
            var m = Owner(b.Parent);
            if (b.Parent is not AnonymousFunctionExpressionSyntax) head += $" {S}F();";
            if (m != null)
            {
                foreach (var p in m.Parameters) if (p.RefKind == RefKind.Out) head += $" @{p.Name} = default;";
                if (Returns(m) && !IsIterator(b) && (b.Parent is not AnonymousFunctionExpressionSyntax || all.Any(x => b.Span.Contains(x.Node.Span))))
                    tail = m.RefKind != RefKind.None ? " throw null;" : " return default;";
                if (m.MethodKind == MethodKind.StaticConstructor) { head += $" {S}In(); try {{"; tail = $" }} finally {{ {S}Out(); }}"; }
            }
        }
        var open = Lead(b.OpenBraceToken) + (Flat > 0 ? " {" : "{") + head;
        if (copy == null && at.TryGetValue(b, out var list))
        {
            var t = new StringBuilder(open);
            foreach (var m in list) t.Append($" if ({On(m)}) {{{(m.Node == b ? "" : Copied(b, m, () => Statements(b)))} }} else");
            return t.Append(" {").Append(Trail(b.OpenBraceToken)).Append(Statements(b)).Append(Lead(b.CloseBraceToken)).Append('}').Append(tail).Append(" }").Append(Trail(b.CloseBraceToken)).ToString();
        }
        return open + Trail(b.OpenBraceToken) + Statements(b) + Lead(b.CloseBraceToken) + tail + " }" + Trail(b.CloseBraceToken);
    }

    static bool IsIterator(BlockSyntax b) => b.DescendantNodes(x => x is not (AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax) || x == b).Any(x => x is YieldStatementSyntax);

    string? Arrow(ArrowExpressionClauseSyntax a)
    {
        if (copy != null || !at.TryGetValue(a, out var list) || Owner(a.Parent) is not { } m) return null;
        DropSemicolon(a.Parent!);
        var get = a.Parent is PropertyDeclarationSyntax or IndexerDeclarationSyntax;
        var e = a.Expression;
        string Body(string s) => (e is ThrowExpressionSyntax || !Returns(m) ? "" : "return ") + s + ";";
        var t = new StringBuilder(Lead(a.ArrowToken)).Append(get ? "{ get { " : "{ ");
        foreach (var x in list) t.Append($"if ({On(x)}) {{ {Body(Copied(e, x, () => Render(e)))} }} else ");
        return t.Append("{ ").Append(Trail(a.ArrowToken)).Append(Lead(e)).Append(Body(Core(e))).Append(" }").Append(get ? " } }" : " }").Append(Trail(e)).ToString();
    }

    /// <summary>What a static initializer reaches runs once, for whichever test comes first.</summary>
    string? StaticValue(EqualsValueClauseSyntax e)
    {
        var field = e.Parent is VariableDeclaratorSyntax { Parent.Parent: FieldDeclarationSyntax f } && f.Modifiers.Any(SyntaxKind.StaticKeyword);
        var property = e.Parent is PropertyDeclarationSyntax p && p.Modifiers.Any(SyntaxKind.StaticKeyword);
        if (!field && !property || e.Value is InitializerExpressionSyntax || Model.GetConstantValue(e.Value).HasValue) return null;
        if (Model.GetTypeInfo(e.Value).ConvertedType is not { } type || !IsPassable(type)) return null;
        return Token(e.EqualsToken) + Lead(e.Value) + " " + Returned(type, $"{S}Out{Argument(type)}({S}In(), {Passed(type, Core(e.Value))})") + Trail(e.Value);
    }
}
