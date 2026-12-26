using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Helper;

sealed class Decision
{
    public int File;
    public int[] At = [];
    public int[][] Conditions = [];
    public List<(int Id, bool Outcome, sbyte[] Values)> Ends = [];
}

/// <summary>What every probe stands for. A probe keeps its number when a file is rendered again.</summary>
sealed class Map(int first)
{
    readonly Dictionary<(int, TextSpan, string, int), int> ids = [];
    public int Next = first;
    public readonly HashSet<int> Bad = [];
    public readonly SortedDictionary<int, object[]> Functions = [], Statements = [], Arms = [];
    public readonly Dictionary<(int, TextSpan), Decision> Decisions = [];
    public readonly Dictionary<string, int> Counts = [];

    public int Id(int file, SyntaxNode n, string kind, int part = 0)
    {
        lock (ids)
        {
            if (!ids.TryGetValue((file, n.Span, kind, part), out var id)) ids[(file, n.Span, kind, part)] = id = Next++;
            return id;
        }
    }

    /// <summary>Two numbers in a row.</summary>
    public int Pair(int file, SyntaxNode n, string kind)
    {
        lock (ids)
        {
            if (!ids.TryGetValue((file, n.Span, kind, 0), out var id)) { ids[(file, n.Span, kind, 0)] = id = Next; Next += 2; }
            return id;
        }
    }

    public void Count(string what) { lock (Counts) Counts[what] = Counts.GetValueOrDefault(what) + 1; }
}

/// <summary>Statement, function, branch and condition probes.</summary>
sealed class Coverage(SyntaxTree tree, SemanticModel model, int file, Map map) : Renderer(tree, model)
{
    const int MostEnds = 32;
    readonly HashSet<SyntaxNode> taken = [];

    int[] At(TextSpan s)
    {
        var p = Text.Lines.GetLinePositionSpan(s);
        return [p.Start.Line + 1, p.Start.Character + 1, p.End.Line + 1, p.End.Character + 1];
    }

    string? Arm(SyntaxNode n, string kind, int group, out int id, int part = 0, SyntaxNode? shown = null)
    {
        id = map.Id(file, n, kind, part);
        if (map.Bad.Contains(id)) return null;
        lock (map.Arms) map.Arms[id] = [file, At((shown ?? n).Span), kind, group];
        return "";
    }

    protected override string? Special(SyntaxNode n)
    {
        if (HasNoCode(n) || IsExcluded(n) || IsExpressionTree(n))
        {
            if (n is AnonymousFunctionExpressionSyntax) map.Count("expression trees");
            return Quiet(n);
        }
        if (n is StatementSyntax s and not BlockSyntax && s.Parent is not (BlockSyntax or SwitchSectionSyntax or GlobalStatementSyntax or LabeledStatementSyntax))
            return Lead(s) + "{ " + Probe(s) + Strip(s, Inner(s)) + " }" + Trail(s);
        return Node(n);
    }

    string Inner(SyntaxNode n) => Node(n) ?? Plain(n);

    string? Node(SyntaxNode n)
    {
        switch (n)
        {
            case BlockSyntax b: return Block(b);
            case SwitchStatementSyntax w: return Switch(w);
            case SwitchSectionSyntax c: return Section(c);
            case LabeledStatementSyntax l: return Token(l.Identifier) + Token(l.ColonToken) + Listed(l.Statement);
            case ArrowExpressionClauseSyntax a: return Arrow(a);
            case AnonymousFunctionExpressionSyntax { ExpressionBody: not null } f: return Lambda(f);
            case EqualsValueClauseSyntax e: return Initializer(e);
            case InterpolationSyntax i: return Hole(i);
            case SwitchExpressionArmSyntax a: return ExpressionArm(a);
            case ExpressionSyntax e when IsDecision(e): return Decide(e);
            case BinaryExpressionSyntax c when c.IsKind(SyntaxKind.CoalesceExpression):
                return Nullable(c, c.Left) is { } left ? left + Token(c.OperatorToken) + Render(c.Right) : null;
            case ConditionalAccessExpressionSyntax c:
                return Nullable(c, c.Expression) is { } from ? from + Token(c.OperatorToken) + Render(c.WhenNotNull) : null;
            case AssignmentExpressionSyntax a when a.IsKind(SyntaxKind.CoalesceAssignmentExpression): return Assigned(a);
            case InvocationExpressionSyntax i: return Captured(i);
        }
        return null;
    }

    // ---- statements

    string Probe(StatementSyntax s)
    {
        if (s is BlockSyntax or LocalFunctionStatementSyntax or EmptyStatementSyntax or LabeledStatementSyntax || IsConst(s)) return "";
        var id = map.Id(file, s, "statement");
        if (map.Bad.Contains(id)) return "";
        var head = Header(s);
        lock (map.Statements) map.Statements[id] = [file, At(head), At(s.Span), s.Kind().ToString()];
        return $"{S}H({id}); ";
    }

    /// <summary>The part of a statement that is not other statements.</summary>
    static TextSpan Header(StatementSyntax s) => s switch
    {
        IfStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        WhileStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        ForStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        CommonForEachStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        UsingStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        LockStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        FixedStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.CloseParenToken.Span.End),
        SwitchStatementSyntax x => TextSpan.FromBounds(x.SpanStart, x.OpenBraceToken.GetPreviousToken().Span.End),
        DoStatementSyntax x => TextSpan.FromBounds(x.WhileKeyword.SpanStart, x.Span.End),
        TryStatementSyntax x => x.TryKeyword.Span,
        CheckedStatementSyntax x => x.Keyword.Span,
        UnsafeStatementSyntax x => x.UnsafeKeyword.Span,
        _ => s.Span,
    };

    string Listed(StatementSyntax s, string before = "")
    {
        if (HasNoCode(s) || IsExcluded(s)) return Lead(s) + before + Strip(s, Quiet(s)) + Trail(s);
        return Lead(s) + before + Probe(s) + Strip(s, Inner(s)) + Trail(s);
    }

    string Function(SyntaxNode owner, SyntaxNode body)
    {
        var id = map.Id(file, body, "function");
        if (map.Bad.Contains(id)) return "";
        lock (map.Functions) map.Functions[id] = [file, At(owner.Span), At(body.Span), owner.Kind().ToString()];
        return $" {S}H({id});";
    }

    string Block(BlockSyntax b)
    {
        var t = new StringBuilder(Lead(b.OpenBraceToken)).Append(Flat > 0 ? " {" : "{");
        if (IsFunction(b.Parent)) t.Append(Function(b.Parent!, b));
        t.Append(Trail(b.OpenBraceToken));
        foreach (var s in b.Statements) t.Append(Listed(s));
        return t.Append(Token(b.CloseBraceToken)).ToString();
    }

    string Switch(SwitchStatementSyntax w)
    {
        var t = new StringBuilder();
        foreach (var c in w.ChildNodesAndTokens())
        {
            if (c.IsNode) { t.Append(Render(c.AsNode()!)); continue; }
            var token = c.AsToken();
            if (token != w.OpenBraceToken || w.Sections.Count == 0 || w.Sections.Any(s => s.Labels.Any(l => l is DefaultSwitchLabelSyntax)))
            {
                t.Append(Token(token));
                continue;
            }
            var group = map.Id(file, w, "switch");
            t.Append(Lead(token)).Append('{');
            if (Arm(w, "no case", group, out var id) != null) t.Append($" default: {S}H({id}); break;");
            t.Append(Trail(token));
        }
        return t.ToString();
    }

    string Section(SwitchSectionSyntax c)
    {
        var t = new StringBuilder();
        foreach (var l in c.Labels) t.Append(Render(l));
        var group = map.Id(file, c.Parent!, "switch");
        var before = Arm(c, "case", group, out var id, 0, c.Labels[0]) != null ? $"{S}H({id}); " : "";
        foreach (var s in c.Statements) { t.Append(Listed(s, before)); before = ""; }
        return t.ToString();
    }

    // ---- expression bodies

    string Body(ExpressionSyntax e, bool returns) =>
        e is ThrowExpressionSyntax || !returns ? Core(e) + ";" : "return " + Core(e) + ";";

    string? Entered(SyntaxNode owner, ExpressionSyntax e)
    {
        var id = map.Id(file, e, "body");
        if (map.Bad.Contains(id)) return null;
        lock (map.Statements) map.Statements[id] = [file, At(e.Span), At(e.Span), "Body"];
        return $"{S}H({id});{Function(owner, e)} ";
    }

    string? Arrow(ArrowExpressionClauseSyntax a)
    {
        if (Owner(a.Parent) is not { } m || Entered(a.Parent!, a.Expression) is not { } probe) return null;
        DropSemicolon(a.Parent!);
        var get = a.Parent is PropertyDeclarationSyntax or IndexerDeclarationSyntax;
        var e = a.Expression;
        return Lead(a.ArrowToken) + (get ? "{ get { " : "{ ") + probe + Trail(a.ArrowToken) + Lead(e) + Body(e, Returns(m)) + (get ? " } }" : " }") + Trail(e);
    }

    string? Lambda(AnonymousFunctionExpressionSyntax f)
    {
        var e = f.ExpressionBody!;
        map.Count("expression lambdas");
        if (Owner(f) is not { } m) { map.Count("expression lambdas without a symbol"); return null; }
        // From text alone, a call may or may not return a value.
        if (e is InvocationExpressionSyntax or AwaitExpressionSyntax or AssignmentExpressionSyntax or PostfixUnaryExpressionSyntax or ObjectCreationExpressionSyntax || e.Kind() is SyntaxKind.PreIncrementExpression or SyntaxKind.PreDecrementExpression)
            map.Count(Returns(m) ? "expression lambdas that need types: value" : "expression lambdas that need types: no value");
        if (Entered(f, e) is not { } probe) return null;
        var t = new StringBuilder();
        foreach (var c in f.ChildNodesAndTokens())
            t.Append(c.IsNode ? c.AsNode() == e ? Lead(e) + "{ " + probe + Body(e, Returns(m)) + " }" + Trail(e) : Render(c.AsNode()!) : Token(c.AsToken()));
        return t.ToString();
    }

    string? Initializer(EqualsValueClauseSyntax e)
    {
        var field = e.Parent is VariableDeclaratorSyntax { Parent.Parent: BaseFieldDeclarationSyntax };
        if (!field && e.Parent is not PropertyDeclarationSyntax || e.Value is InitializerExpressionSyntax) return null;
        if (TypeName(Model.GetTypeInfo(e.Value).ConvertedType) is not { } type) return null;
        var id = map.Id(file, e.Value, "initializer");
        if (map.Bad.Contains(id)) return null;
        lock (map.Statements) map.Statements[id] = [file, At(e.Value.Span), At(e.Parent!.Span), "Initializer"];
        return Token(e.EqualsToken) + Lead(e.Value) + $"{S}V<{type}>({S}K({id}), {Core(e.Value)})" + Trail(e.Value);
    }

    string? ExpressionArm(SwitchExpressionArmSyntax a)
    {
        var group = map.Id(file, a.Parent!, "switch");
        if (Arm(a, "case", group, out var id, 0, a.Pattern) == null) return null;
        var t = new StringBuilder();
        foreach (var c in a.ChildNodesAndTokens())
        {
            if (c.IsToken) { t.Append(Token(c.AsToken())); continue; }
            var n = c.AsNode()!;
            if (n != a.Expression) t.Append(Render(n));
            else if (n is ThrowExpressionSyntax x) t.Append(Lead(n)).Append($"throw {S}V<global::System.Exception>({S}K({id}), {Core(x.Expression)})").Append(Trail(n));
            else t.Append(Lead(n)).Append($"{S}P({id}) ? ({Core(n)}) : throw null").Append(Trail(n));
        }
        return t.ToString();
    }

    // ---- null

    string? Nullable(ExpressionSyntax whole, ExpressionSyntax value)
    {
        var type = Model.GetTypeInfo(value).Type;
        if (type == null || TypeName(type) == null || type.TypeKind == TypeKind.Dynamic || value is ThisExpressionSyntax or BaseExpressionSyntax) return null;
        // The second link of `a?.b?.c` starts with a dot: it is no expression of its own.
        if (value.GetFirstToken().Parent is MemberBindingExpressionSyntax or BracketedArgumentListSyntax { Parent: ElementBindingExpressionSyntax }) { map.Count("null checks inside a chain, not measured"); return null; }
        // N marks the first number for null and the second otherwise.
        var group = map.Pair(file, whole, "null");
        var second = group + 1;
        if (map.Bad.Contains(group)) return null;
        lock (map.Arms)
        {
            map.Arms[group] = [file, At(whole.Span), "null", group];
            map.Arms[second] = [file, At(whole.Span), "not null", group];
        }
        return Lead(value) + $"{S}N({group}, {Core(value)})" + Trail(value);
    }

    string? Assigned(AssignmentExpressionSyntax a)
    {
        if (a.Right is ThrowExpressionSyntax || TypeName(Model.GetTypeInfo(a.Right).ConvertedType) is not { } type) return null;
        if (Arm(a, "was null", map.Id(file, a, "assigned"), out var id) == null) return null;
        return Render(a.Left) + Token(a.OperatorToken) + Lead(a.Right) + $"{S}V<{type}>({S}K({id}), {Core(a.Right)})" + Trail(a.Right);
    }

    /// <summary>A parameter that receives an argument's source text must still receive the original text.</summary>
    string? Captured(InvocationExpressionSyntax i)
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
                return position >= 0 && position < i.ArgumentList.Arguments.Count && i.ArgumentList.Arguments[position].NameColon == null ? i.ArgumentList.Arguments[position].Expression : null;
            }
            if (Given(p.Name, p.Ordinal) != null) continue;
            var target = m.Parameters.FirstOrDefault(x => x.Name == about);
            var e = target != null ? Given(about, target.Ordinal)
                : m.ReducedFrom != null && full.Parameters[0].Name == about && i.Expression is MemberAccessExpressionSyntax r ? r.Expression : null;
            if (e != null) more += $", {p.Name}: {SymbolDisplay.FormatLiteral(e.ToString(), true)}";
        }
        if (more == null) return null;
        map.Count("calls that capture an argument's text");
        var l = i.ArgumentList;
        var t = new StringBuilder(Render(i.Expression)).Append(Token(l.OpenParenToken));
        foreach (var c in l.Arguments.GetWithSeparators()) t.Append(c.IsNode ? Render(c.AsNode()!) : Token(c.AsToken()));
        return t.Append(Lead(l.CloseParenToken)).Append(l.Arguments.Count == 0 ? more[2..] : more).Append(')').Append(Trail(l.CloseParenToken)).ToString();
    }

    // ---- decisions

    static bool IsCondition(ExpressionSyntax e) => e.Parent switch
    {
        IfStatementSyntax x => x.Condition == e,
        WhileStatementSyntax x => x.Condition == e,
        DoStatementSyntax x => x.Condition == e,
        ForStatementSyntax x => x.Condition == e,
        ConditionalExpressionSyntax x => x.Condition == e,
        WhenClauseSyntax x => x.Condition == e,
        CatchFilterClauseSyntax x => x.FilterExpression == e,
        _ => false,
    };

    static bool Joins(SyntaxNode? n) => n is ParenthesizedExpressionSyntax || n != null && n.Kind() is SyntaxKind.LogicalNotExpression or SyntaxKind.LogicalAndExpression or SyntaxKind.LogicalOrExpression;

    bool IsDecision(ExpressionSyntax e)
    {
        if (taken.Contains(e)) return false;
        if (IsCondition(e)) return IsUsable(e);
        if (e.Kind() is not (SyntaxKind.LogicalAndExpression or SyntaxKind.LogicalOrExpression)) return false;
        var top = e;
        while (Joins(top.Parent))
        {
            top = (ExpressionSyntax)top.Parent!;
            if (top is BinaryExpressionSyntax) return false;
        }
        return !IsCondition(top) && IsUsable(e);
    }

    bool IsUsable(ExpressionSyntax e)
    {
        if (Model.GetConstantValue(e).HasValue) return false;
        if (Model.GetTypeInfo(e).Type is not { } t || t.TypeKind == TypeKind.Dynamic) return false;
        foreach (var n in e.DescendantNodesAndSelf(x => x == e || Joins(x)))
            if (Joins(n) && Model.GetSymbolInfo(n).Symbol is IMethodSymbol { MethodKind: MethodKind.UserDefinedOperator }) return false;
        return true;
    }

    static (long True, long False) Ends(ExpressionSyntax e)
    {
        switch (e)
        {
            case ParenthesizedExpressionSyntax p: return Ends(p.Expression);
            case PrefixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.LogicalNotExpression): { var x = Ends(u.Operand); return (x.False, x.True); }
            case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalAndExpression): { var (l, r) = (Ends(b.Left), Ends(b.Right)); return (l.True * r.True, l.False + l.True * r.False); }
            case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalOrExpression): { var (l, r) = (Ends(b.Left), Ends(b.Right)); return (l.True + l.False * r.True, l.False * r.False); }
        }
        return (1, 1);
    }

    static void Leaves(ExpressionSyntax e, long times, List<(ExpressionSyntax Leaf, long Times)> found)
    {
        switch (e)
        {
            case ParenthesizedExpressionSyntax p: Leaves(p.Expression, times, found); return;
            case PrefixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.LogicalNotExpression): Leaves(u.Operand, times, found); return;
            case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalAndExpression): Leaves(b.Left, times, found); Leaves(b.Right, times * Ends(b.Left).True, found); return;
            case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalOrExpression): Leaves(b.Left, times, found); Leaves(b.Right, times * Ends(b.Left).False, found); return;
        }
        found.Add((e, times));
    }

    string? Decide(ExpressionSyntax e)
    {
        // A single condition is its own leaf.
        taken.Add(e);
        var leaves = new List<(ExpressionSyntax Leaf, long Times)>();
        Leaves(e, 1, leaves);
        var (yes, no) = Ends(e);
        var whole = yes + no > MostEnds || leaves.Any(l => l.Times > 1 && Declares(l.Leaf));
        if (Enumerable.Range(0, whole ? 2 : (int)(yes + no)).Any(k => map.Bad.Contains(map.Id(file, e, "end", k)))) return Node(e);
        if (whole) { leaves = [(e, 1)]; map.Count("decisions kept whole"); }
        map.Count(leaves.Count > 1 ? "decisions with several conditions" : "decisions with one condition");
        var d = new Decision { File = file, At = At(e.Span), Conditions = [.. leaves.Select(l => At(l.Leaf.Span))] };
        Flat++;
        var texts = leaves.Select(l => whole ? Plain(e) : Render(l.Leaf)).ToList();
        Flat--;
        var part = 0;
        string End(bool outcome, sbyte[] values)
        {
            var end = map.Id(file, e, "end", part++);
            d.Ends.Add((end, outcome, values));
            return outcome ? $"({S}P({end}) || true)" : $"({S}P({end}) && false)";
        }
        string Leaf(int i, sbyte[] p, Func<sbyte[], string> t, Func<sbyte[], string> f)
        {
            sbyte[] With(sbyte v) { var q = (sbyte[])p.Clone(); q[i] = v; return q; }
            return $"(({texts[i]}) ? {t(With(1))} : {f(With(0))})";
        }
        string Build(ExpressionSyntax x, sbyte[] p, Func<sbyte[], string> t, Func<sbyte[], string> f)
        {
            switch (x)
            {
                case ParenthesizedExpressionSyntax q: return Build(q.Expression, p, t, f);
                case PrefixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.LogicalNotExpression): return Build(u.Operand, p, f, t);
                case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalAndExpression): return Build(b.Left, p, q => Build(b.Right, q, t, f), f);
                case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalOrExpression): return Build(b.Left, p, t, q => Build(b.Right, q, t, f));
            }
            return Leaf(leaves.FindIndex(l => l.Leaf == x), p, t, f);
        }
        var none = Enumerable.Repeat((sbyte)-1, leaves.Count).ToArray();
        var text = whole ? Leaf(0, none, q => End(true, q), q => End(false, q)) : Build(e, none, q => End(true, q), q => End(false, q));
        lock (map.Decisions) map.Decisions[(file, e.Span)] = d;
        return Lead(e) + text + (Flat > 0 ? "" : Lines(e.ToString())) + Trail(e);
    }
}
