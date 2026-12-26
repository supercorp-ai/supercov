using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Helper;

sealed class Mutant
{
    public int Id, File;
    public required SyntaxNode Node;
    /// <summary>What replaces the node, on one line.</summary>
    public required string Text;
    public required string Name;
    /// <summary>Where the choice is made: 0 in the expression, 1 around the statement, 2 around the block.</summary>
    public int Level;
    public SyntaxNode? Host;
    /// <summary>Why the mutant is not in the build.</summary>
    public string? Dropped;
    public bool Static;
    /// <summary>Another mutant lies inside this removed block, so removing the block says little more.</summary>
    public bool Ignored;
    public bool Removes => Text is "{}" or ";";
}

/// <summary>Finds the same mutants as Stryker.NET's Standard level.</summary>
sealed class Finder(SemanticModel model, int file, List<Mutant> found)
{
    static readonly Dictionary<SyntaxKind, (string Name, string[] To)> Binary = new()
    {
        [SyntaxKind.AddExpression] = ("Arithmetic", ["-"]), [SyntaxKind.SubtractExpression] = ("Arithmetic", ["+"]),
        [SyntaxKind.MultiplyExpression] = ("Arithmetic", ["/"]), [SyntaxKind.DivideExpression] = ("Arithmetic", ["*"]), [SyntaxKind.ModuloExpression] = ("Arithmetic", ["*"]),
        [SyntaxKind.GreaterThanExpression] = ("Equality", ["<", ">="]), [SyntaxKind.LessThanExpression] = ("Equality", [">", "<="]),
        [SyntaxKind.GreaterThanOrEqualExpression] = ("Equality", ["<", ">"]), [SyntaxKind.LessThanOrEqualExpression] = ("Equality", [">", "<"]),
        [SyntaxKind.EqualsExpression] = ("Equality", ["!="]), [SyntaxKind.NotEqualsExpression] = ("Equality", ["=="]),
        [SyntaxKind.LogicalAndExpression] = ("Logical", ["||"]), [SyntaxKind.LogicalOrExpression] = ("Logical", ["&&"]),
        [SyntaxKind.LeftShiftExpression] = ("Bitwise", [">>", ">>>"]), [SyntaxKind.RightShiftExpression] = ("Bitwise", ["<<", ">>>"]), [SyntaxKind.UnsignedRightShiftExpression] = ("Bitwise", ["<<", ">>"]),
        [SyntaxKind.BitwiseOrExpression] = ("Bitwise", ["&"]), [SyntaxKind.BitwiseAndExpression] = ("Bitwise", ["|"]),
    };

    static readonly Dictionary<SyntaxKind, string[]> Assign = new()
    {
        [SyntaxKind.AddAssignmentExpression] = ["-="], [SyntaxKind.SubtractAssignmentExpression] = ["+="],
        [SyntaxKind.MultiplyAssignmentExpression] = ["/="], [SyntaxKind.DivideAssignmentExpression] = ["*="], [SyntaxKind.ModuloAssignmentExpression] = ["*="],
        [SyntaxKind.AndAssignmentExpression] = ["|=", "^="], [SyntaxKind.OrAssignmentExpression] = ["&=", "^="], [SyntaxKind.ExclusiveOrAssignmentExpression] = ["|=", "&="],
        [SyntaxKind.LeftShiftAssignmentExpression] = [">>=", ">>>="], [SyntaxKind.RightShiftAssignmentExpression] = ["<<=", ">>>="], [SyntaxKind.UnsignedRightShiftAssignmentExpression] = ["<<=", ">>="],
        [SyntaxKind.CoalesceAssignmentExpression] = ["="],
    };

    static readonly Dictionary<string, string> Linq = Pairs(
        "FirstOrDefault First", "SingleOrDefault Single", "All Any", "Skip Take", "SkipWhile TakeWhile", "Min Max", "OrderBy OrderByDescending", "ThenBy ThenByDescending",
        "Reverse AsEnumerable", "Union Intersect", "Concat Except", "MinBy MaxBy", "SkipLast TakeLast", "Order OrderDescending", "UnionBy IntersectBy", "Append Prepend");

    static readonly HashSet<string> NeedsArgument = ["All", "SkipWhile", "TakeWhile", "OrderBy", "OrderByDescending", "ThenBy", "ThenByDescending", "Union", "Intersect", "SkipLast", "TakeLast", "MaxBy", "MinBy", "IntersectBy", "UnionBy", "Append", "Prepend"];

    static Dictionary<string, string> Pairs(params string[] pairs)
    {
        var d = new Dictionary<string, string> { ["Last"] = "First", ["Sum"] = "Max", ["Count"] = "Sum", ["Average"] = "Min" };
        foreach (var p in pairs) { var q = p.Split(' '); d[q[0]] = q[1]; d[q[1]] = q[0]; }
        return d;
    }

    /// <summary>The node on one line, without comments.</summary>
    public static string Line(SyntaxNode n)
    {
        if (n is InterpolatedStringExpressionSyntax) return n.ToString();
        var b = new StringBuilder();
        foreach (var c in n.ChildNodesAndTokens())
        {
            var s = c.IsNode ? Line(c.AsNode()!) : c.AsToken().Text;
            if (s.Length == 0) continue;
            if (b.Length > 0) b.Append(' ');
            b.Append(s);
        }
        return b.ToString();
    }

    void Add(SyntaxNode n, string text, string name)
    {
        for (var i = found.Count - 1; i >= 0 && found[i].Node == n; i--) if (found[i].Text == text) return;
        found.Add(new Mutant { File = file, Node = n, Text = text, Name = name + " mutation", Static = IsStatic(n) });
    }

    static bool IsStatic(SyntaxNode n)
    {
        foreach (var a in n.Ancestors())
        {
            if (a is ConstructorDeclarationSyntax c) return c.Modifiers.Any(SyntaxKind.StaticKeyword);
            if (a is FieldDeclarationSyntax f) return f.Modifiers.Any(SyntaxKind.StaticKeyword);
            if (a is EqualsValueClauseSyntax { Parent: PropertyDeclarationSyntax p }) return p.Modifiers.Any(SyntaxKind.StaticKeyword);
            if (a is MemberDeclarationSyntax) return false;
        }
        return false;
    }

    static bool IsString(ExpressionSyntax e) => e.Kind() is SyntaxKind.StringLiteralExpression or SyntaxKind.InterpolatedStringExpression;

    public void Visit(SyntaxNode n)
    {
        switch (n)
        {
            case BinaryExpressionSyntax b: OnBinary(b); break;
            case LiteralExpressionSyntax l: OnLiteral(l); break;
            case InterpolatedStringExpressionSyntax s when s.Contents.Count > 0: Add(s, "$\"\"", "String"); break;
            case AssignmentExpressionSyntax a: OnAssignment(a); break;
            case PrefixUnaryExpressionSyntax u: OnPrefix(u); break;
            case PostfixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.PostIncrementExpression): Add(u, Line(u.Operand) + "--", "PostIncrementExpression to PostDecrementExpression"); break;
            case PostfixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.PostDecrementExpression): Add(u, Line(u.Operand) + "++", "PostDecrementExpression to PostIncrementExpression"); break;
            case CheckedExpressionSyntax c when c.IsKind(SyntaxKind.CheckedExpression): Add(c, Line(c.Expression), "Remove checked expression"); break;
            case ConditionalExpressionSyntax c when !c.Condition.DescendantNodes().OfType<DeclarationPatternSyntax>().Any():
                Add(c, $"(true ? {Line(c.WhenTrue)} : {Line(c.WhenFalse)})", "Conditional (true)");
                Add(c, $"(false ? {Line(c.WhenTrue)} : {Line(c.WhenFalse)})", "Conditional (false)");
                break;
            case IsPatternExpressionSyntax p:
                Add(p, Line(p.Expression) + " is " + (p.Pattern is UnaryPatternSyntax not ? Line(not.Pattern) : "not " + (p.Pattern is BinaryPatternSyntax ? "(" + Line(p.Pattern) + ")" : Line(p.Pattern))), "Equality");
                break;
            case BinaryPatternSyntax p: Add(p, Line(p.Left) + (p.IsKind(SyntaxKind.AndPattern) ? " or " : " and ") + Line(p.Right), "Logical"); break;
            case RelationalPatternSyntax p:
                foreach (var to in p.OperatorToken.Kind() switch { SyntaxKind.LessThanEqualsToken or SyntaxKind.GreaterThanEqualsToken => new[] { ">", "<" }, SyntaxKind.LessThanToken => [">", "<="], _ => ["<", ">="] })
                    Add(p, to + " " + Line(p.Expression), "Equality");
                break;
            case MemberAccessExpressionSyntax m: OnMember(m, m.Name, Line(m.Expression) + "."); break;
            case MemberBindingExpressionSyntax m: OnMember(m, m.Name, "."); break;
            case InvocationExpressionSyntax i: OnInvocation(i); break;
            case BlockSyntax b: OnBlock(b); break;
            case StatementSyntax s: OnStatement(s); break;
            case InitializerExpressionSyntax { Expressions.Count: > 0 } i when i.IsKind(SyntaxKind.ArrayInitializerExpression) && i.Parent is not (ArrayCreationExpressionSyntax or ImplicitArrayCreationExpressionSyntax or StackAllocArrayCreationExpressionSyntax or ImplicitStackAllocArrayCreationExpressionSyntax or InitializerExpressionSyntax):
                Add(i, "{ }", "Array initializer"); break;
            case BaseObjectCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o:
                Add(o, Without(o, o.Initializer!), (o.Initializer!.IsKind(SyntaxKind.CollectionInitializerExpression) ? "Collection" : "Object") + " initializer"); break;
            case ArrayCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o: Add(o, Without(o, o.Initializer!), "Array initializer"); break;
            case StackAllocArrayCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o: Add(o, Without(o, o.Initializer!), "Array initializer"); break;
            case ImplicitArrayCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o when model.GetTypeInfo(o).Type is IArrayTypeSymbol { ElementType: { IsAnonymousType: false } element }:
                Add(o, $"new {element.ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat)}[] {{ }}", "Array initializer"); break;
        }
        if (n is ExpressionSyntax e) OnCondition(e);
    }

    static string Without(SyntaxNode n, InitializerExpressionSyntax i) => string.Join(' ', n.ChildNodesAndTokens().Select(c => c.AsNode() == i ? "{ }" : c.IsNode ? Line(c.AsNode()!) : c.AsToken().Text));

    void OnBinary(BinaryExpressionSyntax b)
    {
        var (l, r) = (Line(b.Left), Line(b.Right));
        if (b.IsKind(SyntaxKind.CoalesceExpression))
        {
            var nullable = MaybeNull(b.Right);
            if (!b.Right.IsKind(SyntaxKind.ThrowExpression))
            {
                if (nullable) Add(b, $"{r} ?? {l}", "Null coalescing mutation (left to right)");
                Add(b, r, "Null coalescing mutation (remove left)");
            }
            if (nullable || b.Right.IsKind(SyntaxKind.CollectionExpression)) Add(b, l, "Null coalescing mutation (remove right)");
            return;
        }
        if (b.IsKind(SyntaxKind.ExclusiveOrExpression))
        {
            var isBool = model.GetTypeInfo(b).Type?.SpecialType == SpecialType.System_Boolean;
            Add(b, isBool ? $"{l} == {r}" : $"~({l} ^ {r})", isBool ? "Logical" : "Bitwise");
            return;
        }
        if (!Binary.TryGetValue(b.Kind(), out var to)) return;
        // Without types: only when a side is a string literal. With them, joining strings has no minus at all.
        if (b.IsKind(SyntaxKind.AddExpression) && (IsString(b.Left) || IsString(b.Right) || model.GetTypeInfo(b).Type?.SpecialType == SpecialType.System_String)) return;
        foreach (var op in to.To) Add(b, $"{l} {op} {r}", to.Name);
    }

    bool MaybeNull(ExpressionSyntax e)
    {
        var t = model.GetTypeInfo(e);
        return t.ConvertedType is { TypeKind: TypeKind.Error or TypeKind.Unknown } || t.Nullability.FlowState == NullableFlowState.MaybeNull;
    }

    void OnLiteral(LiteralExpressionSyntax l)
    {
        if (l.IsKind(SyntaxKind.TrueLiteralExpression)) Add(l, "false", "Boolean");
        else if (l.IsKind(SyntaxKind.FalseLiteralExpression)) Add(l, "true", "Boolean");
        else if (l.IsKind(SyntaxKind.StringLiteralExpression))
        {
            if (l.Parent?.Parent?.Parent is ObjectCreationExpressionSyntax o && o.Type.ToString() is "Regex" or "System.Text.RegularExpressions.Regex" or "Guid" or "System.Guid") return;
            Add(l, (string?)l.Token.Value == "" ? "\"Stryker was here!\"" : "\"\"", "String");
        }
    }

    void OnAssignment(AssignmentExpressionSyntax a)
    {
        if (!Assign.TryGetValue(a.Kind(), out var to)) return;
        if (a.IsKind(SyntaxKind.AddAssignmentExpression) && (IsString(a.Right) || model.GetTypeInfo(a.Left).Type?.SpecialType == SpecialType.System_String)) return;
        foreach (var op in to) Add(a, $"{Line(a.Left)} {op} {Line(a.Right)}", "Assignment");
    }

    void OnPrefix(PrefixUnaryExpressionSyntax u)
    {
        var x = Line(u.Operand);
        switch (u.Kind())
        {
            case SyntaxKind.UnaryMinusExpression: Add(u, "+" + x, "UnaryMinusExpression to UnaryPlusExpression"); break;
            case SyntaxKind.UnaryPlusExpression: Add(u, "-" + x, "UnaryPlusExpression to UnaryMinusExpression"); break;
            case SyntaxKind.PreIncrementExpression: Add(u, "--" + x, "PreIncrementExpression to PreDecrementExpression"); break;
            case SyntaxKind.PreDecrementExpression: Add(u, "++" + x, "PreDecrementExpression to PreIncrementExpression"); break;
            case SyntaxKind.BitwiseNotExpression: Add(u, x, "BitwiseNotExpression to un-BitwiseNotExpression"); break;
            case SyntaxKind.LogicalNotExpression: Add(u, x, "LogicalNotExpression to un-LogicalNotExpression"); break;
        }
    }

    void OnMember(ExpressionSyntax access, SimpleNameSyntax name, string before)
    {
        if (access is MemberAccessExpressionSyntax { Expression: PredefinedTypeSyntax { Keyword.ValueText: "string" } } && name.Identifier.ValueText == "Empty")
            Add(access, "\"Stryker was here!\"", "String");
        if (access.Parent is not InvocationExpressionSyntax call || call.Expression != access) return;
        if (!Linq.TryGetValue(name.Identifier.ValueText, out var to) || NeedsArgument.Contains(to) && call.ArgumentList.Arguments.Count == 0) return;
        Add(access, before + to, $"Linq method mutation ({name.Identifier.ValueText}() to {to}())");
    }

    void OnInvocation(InvocationExpressionSyntax i)
    {
        if (i.Expression is not MemberAccessExpressionSyntax { Expression: PredefinedTypeSyntax { Keyword.ValueText: "string" } } m || i.ArgumentList.Arguments.Count == 0) return;
        var name = m.Name.Identifier.ValueText;
        if (!name.StartsWith("IsNullOr")) return;
        var x = Line(i.ArgumentList.Arguments[0].Expression);
        Add(i, $"({x} != null)", "String");
        Add(i, $"({x} != \"\")", "String");
        if (name == "IsNullOrWhiteSpace") Add(i, $"({x}.Trim() != \"\")", "String");
    }

    void OnCondition(ExpressionSyntax e)
    {
        if (e is IsPatternExpressionSyntax || !(e.Parent is IfStatementSyntax i && i.Condition == e || e.Parent is WhileStatementSyntax w && w.Condition == e)) return;
        var x = e;
        while (x is ParenthesizedExpressionSyntax p) x = p.Expression;
        if (x.Kind() is SyntaxKind.LogicalNotExpression or SyntaxKind.EqualsExpression or SyntaxKind.NotEqualsExpression) return;
        Add(e, $"!({Line(e)})", "Negate expression");
    }

    void OnBlock(BlockSyntax b)
    {
        if (b.Statements.Count == 0 || b.Parent is WhileStatementSyntax { Condition: LiteralExpressionSyntax { RawKind: (int)SyntaxKind.TrueLiteralExpression } }) return;
        foreach (var a in b.Ancestors())
        {
            if (a is LocalFunctionStatementSyntax) break;
            if (a is ConstructorDeclarationSyntax { Parent: StructDeclarationSyntax } && b.Statements.OfType<ExpressionStatementSyntax>().Any(s => s.Expression is AssignmentExpressionSyntax)) return;
            if (a is SwitchSectionSyntax) return;
        }
        Add(b, "{}", "Block removal");
    }

    void OnStatement(StatementSyntax s)
    {
        if (s is not (ReturnStatementSyntax { Expression: null } or BreakStatementSyntax or ContinueStatementSyntax or GotoStatementSyntax or ThrowStatementSyntax or YieldStatementSyntax or ExpressionStatementSyntax)) return;
        if (s is ReturnStatementSyntax && (s.FirstAncestorOrSelf<IfStatementSyntax>()?.Condition.DescendantNodes().OfType<DeclarationPatternSyntax>().Any() ?? false)) return;
        if (s is ReturnStatementSyntax or BreakStatementSyntax or ContinueStatementSyntax or GotoStatementSyntax or ThrowStatementSyntax && s.Ancestors().OfType<SwitchSectionSyntax>().Any()) return;
        if (s is ExpressionStatementSyntax)
        {
            static bool Inside(SyntaxNode x) => x is not AnonymousFunctionExpressionSyntax;
            if (s.DescendantNodes(Inside).OfType<AssignmentExpressionSyntax>().Any() || s.DescendantTokens(Inside).Any(t => t.IsKind(SyntaxKind.OutKeyword))) return;
        }
        Add(s, ";", "Statement");
    }
}

/// <summary>Every mutant in one build, each behind a switch read at run time.</summary>
sealed class Mutate : Renderer
{
    readonly List<Mutant> all;
    readonly Dictionary<SyntaxNode, List<Mutant>> at = [];
    Mutant? copy;

    public Mutate(SyntaxTree tree, SemanticModel model, IEnumerable<Mutant> mutants) : base(tree, model)
    {
        all = mutants.Where(m => m.Dropped == null && !m.Ignored).ToList();
        foreach (var m in all)
        {
            while (m.Level < 3 && (m.Host = HostOf(m, m.Level)) == null) m.Level++;
            if (m.Host == null) { m.Dropped = "no place for a switch"; continue; }
            if (!at.TryGetValue(m.Host, out var list)) at[m.Host] = list = [];
            list.Add(m);
        }
        all.RemoveAll(m => m.Dropped != null);
    }

    public static bool Skips(SyntaxNode n) => HasNoCode(n) || IsExcluded(n);

    // ---- where a mutant can be switched

    SyntaxNode? HostOf(Mutant m, int level)
    {
        if (m.Node is BlockSyntax) return level == 1 ? m.Node : null;
        if (level == 0)
        {
            for (SyntaxNode? a = m.Node; a is not (null or StatementSyntax or MemberDeclarationSyntax or AccessorDeclarationSyntax); a = a.Parent)
                if (a is ExpressionSyntax e && IsSwitchable(e) && !Declares(e)) return e;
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

    static string On(Mutant m) => $"{S}On({m.Id})";

    protected override string? Special(SyntaxNode n)
    {
        if (n is StatementSyntax s and not BlockSyntax && IsLoopBody(s)) return Lead(s) + $"{{ {S}L(); " + Strip(s, Changed(s) ?? Plain(s)) + " }" + Trail(s);
        return Changed(n);
    }

    string? Changed(SyntaxNode n)
    {
        if (copy != null && n == copy.Node && n is not BlockSyntax) return " " + Replacement(copy);
        if (Skips(n)) return Quiet(n);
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
                if (m.MethodKind == MethodKind.StaticConstructor) { head += $" {S}Enter(); try {{"; tail = $" }} finally {{ {S}Leave(); }}"; }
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
        var field = e.Parent is VariableDeclaratorSyntax { Parent.Parent: FieldDeclarationSyntax f } && Has(f.Modifiers, SyntaxKind.StaticKeyword);
        var property = e.Parent is PropertyDeclarationSyntax p && Has(p.Modifiers, SyntaxKind.StaticKeyword);
        if (!field && !property || e.Value is InitializerExpressionSyntax || Model.GetConstantValue(e.Value).HasValue) return null;
        if (TypeName(Model.GetTypeInfo(e.Value).ConvertedType) is not { } type) return null;
        return Token(e.EqualsToken) + Lead(e.Value) + $"{S}Leave<{type}>({S}Enter(), {Core(e.Value)})" + Trail(e.Value);
    }
}
