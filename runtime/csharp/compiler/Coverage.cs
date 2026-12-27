using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>Writes one file with a probe for each function, statement, branch and condition, and notes in its map what they are.</summary>
sealed class Coverage(SyntaxTree tree, SemanticModel model, FileMap map) : Renderer(tree, model)
{
    /// <summary>A decision with more ends or conditions than these is measured as one condition: its code would grow with each.</summary>
    const int MostEnds = 32, MostConditions = 24;
    readonly HashSet<SyntaxNode> taken = [];

    /// <summary>The variable that holds the running test's probes in the function being written: one look-up for each call, not for each probe.</summary>
    string? own;

    string Own => own ?? S + "A()";
    string Hit(int probe) => $"{Own}[{Numbers.Mark(probe)}] = 1; ";

    protected override string? Special(SyntaxNode n)
    {
        // Another function has a variable of its own, and the parts of a query become functions too.
        if (IsFunction(n) || n is QueryExpressionSyntax) return Apart(n, Chosen);
        return Chosen(n);
    }

    string Apart(SyntaxNode n, Func<SyntaxNode, string?> how)
    {
        var outer = own;
        own = null;
        try { return how(n) ?? Plain(n); }
        finally { own = outer; }
    }

    string? Chosen(SyntaxNode n)
    {
        if (HasNoCode(n) || IsExcluded(n, Model)) return Quiet(n);
        if (IsExpressionTree(n))
        {
            map.Limitations[(n.Span, "csharp-expression-tree")] = "the code is data for a query provider, which must find it as it is written";
            return Quiet(n);
        }
        if (n is StatementSyntax s and not BlockSyntax && s.Parent is not (BlockSyntax or SwitchSectionSyntax or GlobalStatementSyntax or LabeledStatementSyntax))
            return Lead(s) + "{ " + Probe(s) + Strip(s, Inner(s)) + " }" + Trail(s);
        return Node(n);
    }

    string Inner(SyntaxNode n) => IsFunction(n) ? Apart(n, Node) : Node(n) ?? Plain(n);

    string? Node(SyntaxNode n)
    {
        switch (n)
        {
            case CompilationUnitSyntax u: return Unit(u);
            case BlockSyntax b: return Block(b);
            case CommonForEachStatementSyntax f: return ForEach(f);
            case SwitchStatementSyntax w: return Switch(w);
            case SwitchSectionSyntax c: return Section(c);
            case LabeledStatementSyntax l: return Labeled(l);
            case ArrowExpressionClauseSyntax a: return Arrow(a);
            case AnonymousFunctionExpressionSyntax { ExpressionBody: not null } f: return Lambda(f);
            case EqualsValueClauseSyntax e: return Initializer(e);
            case InterpolationSyntax i: return Hole(i);
            case SwitchExpressionArmSyntax a: return ExpressionArm(a);
            case ExpressionSyntax e when IsDecision(e): return Decide(e);
            case BinaryExpressionSyntax c when c.IsKind(SyntaxKind.CoalesceExpression):
                return Checked(c, c.Left, "logical-value") is { } left ? left + Token(c.OperatorToken) + Render(c.Right) : null;
            case ConditionalAccessExpressionSyntax c:
                return Checked(c, c.Expression, "optional-chain") is { } from ? from + Token(c.OperatorToken) + Render(c.WhenNotNull) : null;
            case AssignmentExpressionSyntax a when a.IsKind(SyntaxKind.CoalesceAssignmentExpression): return Assigned(a);
            case InvocationExpressionSyntax i: return Captured(i);
        }
        return null;
    }

    // ---- statements

    string Probe(StatementSyntax s)
    {
        if (s is BlockSyntax or LocalFunctionStatementSyntax or EmptyStatementSyntax or LabeledStatementSyntax || IsConst(s)) return "";
        var probe = map.Number(s, "statement");
        if (!map.Accepts(s, probe)) return "";
        map.Statements[probe] = s.Span;
        return Hit(probe);
    }

    string Listed(StatementSyntax s, string before = "")
    {
        if (HasNoCode(s) || IsExcluded(s, Model)) return Lead(s) + before + Strip(s, Quiet(s)) + Trail(s);
        return Lead(s) + before + Probe(s) + Strip(s, Inner(s)) + Trail(s);
    }

    /// <summary>A program's top-level statements are the body of a method that is not written.</summary>
    string? Unit(CompilationUnitSyntax u)
    {
        if (!u.Members.Any(m => m is GlobalStatementSyntax)) return null;
        var text = new StringBuilder();
        var first = true;
        foreach (var c in u.ChildNodesAndTokens())
        {
            if (c.AsNode() is not GlobalStatementSyntax { AttributeLists.Count: 0 } g) { text.Append(c.IsNode ? Render(c.AsNode()!) : Token(c.AsToken())); continue; }
            own = "__supercov";
            text.Append(Listed(g.Statement, first ? $"var {own} = {S}A(); " : ""));
            own = null;
            first = false;
        }
        return text.ToString();
    }

    /// <summary>What a function's body begins with.</summary>
    string Function(SyntaxNode owner, SyntaxNode body)
    {
        var probe = map.Number(body, "function");
        if (!map.Accepts(owner, probe)) return "";
        var start = Attributes(owner) is { Count: > 0 } lists ? lists[^1].GetLastToken().GetNextToken().SpanStart : owner.SpanStart;
        map.Functions[probe] = (TextSpan.FromBounds(start, owner.Span.End), Name(owner));
        if (body is BlockSyntax { Statements.Count: 0 }) return " " + Hit(probe);
        own = $"__supercov{probe}";
        return $" var {own} = {S}A(); {Hit(probe)}";
    }

    static string? Name(SyntaxNode n) => n switch
    {
        MethodDeclarationSyntax m => m.Identifier.Text,
        ConstructorDeclarationSyntax c => c.Identifier.Text,
        DestructorDeclarationSyntax d => "~" + d.Identifier.Text,
        OperatorDeclarationSyntax o => "operator " + o.OperatorToken.Text,
        ConversionOperatorDeclarationSyntax c => "operator " + c.Type,
        LocalFunctionStatementSyntax l => l.Identifier.Text,
        AccessorDeclarationSyntax { Parent.Parent: { } owner } a => $"{Name(owner)}.{a.Keyword.Text}",
        PropertyDeclarationSyntax { ExpressionBody: null } p => p.Identifier.Text,
        PropertyDeclarationSyntax p => p.Identifier.Text + ".get",
        IndexerDeclarationSyntax { ExpressionBody: null } => "this[]",
        IndexerDeclarationSyntax => "this[].get",
        EventDeclarationSyntax e => e.Identifier.Text,
        _ => null,
    };

    string Block(BlockSyntax b, string before = "")
    {
        var outer = own;
        var text = new StringBuilder(Lead(b.OpenBraceToken)).Append(Flat > 0 ? " {" : "{").Append(before);
        if (IsFunction(b.Parent)) { own = null; text.Append(Function(b.Parent!, b)); }
        text.Append(Trail(b.OpenBraceToken));
        foreach (var s in b.Statements) text.Append(Listed(s));
        own = outer;
        return text.Append(Token(b.CloseBraceToken)).ToString();
    }

    /// <summary>A probe comes after the label of its statement, where a jump to the label reaches it. A loop that a `continue outer` names has to stay right after its label.</summary>
    string Labeled(LabeledStatementSyntax l)
    {
        var (label, s) = (Token(l.Identifier) + Token(l.ColonToken), l.Statement);
        if (!IsLeftByName(l)) return label + Listed(s);
        var before = Lead(l) + Probe(s);
        label = label[Lead(l).Length..];
        return before + (s is CommonForEachStatementSyntax f && ForEach(f, label) is { } loop ? loop : label + Inner(s));
    }

    static bool IsLeftByName(LabeledStatementSyntax l) =>
        l.Statement is ForStatementSyntax or CommonForEachStatementSyntax or WhileStatementSyntax or DoStatementSyntax or SwitchStatementSyntax
        && l.Statement.DescendantNodes(n => !IsFunction(n)).Any(n => n is BreakStatementSyntax or ContinueStatementSyntax
            && n.DescendantTokens().Any(t => t.IsKind(SyntaxKind.IdentifierToken) && t.ValueText == l.Identifier.ValueText));

    /// <summary>Whether a loop was entered, and whether it was ever left without: `{ var ran = false; foreach (...) { ran = true; ... } if (!ran) ...; }`.</summary>
    string? ForEach(CommonForEachStatementSyntax f, string label = "")
    {
        var none = map.Number(f, "for-each", 0, 2);
        if (!map.Accepts(f, none, 2)) return null;
        map.Arm("for-each", f, none, "zero", "zero iterations");
        map.Arm("for-each", f, none + 1, "entered", "entered");
        var ran = $"__supercovRan{none}";
        var enter = $" {ran} = true; {Hit(none + 1)}";
        var body = f.Statement;
        var text = new StringBuilder(label == "" ? Lead(f) : "").Append($"{{ var {ran} = false; ").Append(label).Append(label == "" ? "" : Lead(f));
        var loop = new StringBuilder();
        foreach (var c in f.ChildNodesAndTokens())
        {
            if (c.IsToken) loop.Append(Token(c.AsToken()));
            else if (c.AsNode() != body) loop.Append(Render(c.AsNode()!));
            else if (body is BlockSyntax b) loop.Append(Block(b, enter));
            else loop.Append(Lead(body)).Append('{').Append(enter).Append(Probe(body)).Append(Strip(body, Inner(body))).Append(" }").Append(Trail(body));
        }
        return text.Append(Strip(f, loop.ToString())).Append($" if (!{ran}) {Hit(none)}}}").Append(Trail(f)).ToString();
    }

    string Switch(SwitchStatementSyntax w)
    {
        var text = new StringBuilder();
        var none = -1;
        foreach (var c in w.ChildNodesAndTokens())
        {
            if (c.IsNode) { text.Append(Render(c.AsNode()!)); continue; }
            var token = c.AsToken();
            var complete = w.Sections.Count == 0 || w.Sections.Any(s => s.Labels.Any(l => l is DefaultSwitchLabelSyntax));
            if (token != w.OpenBraceToken || complete || !map.Accepts(w, none = map.Number(w, "no case"))) { text.Append(Token(token)); continue; }
            text.Append(Lead(token)).Append(Flat > 0 ? " {" : "{").Append($" default: {Hit(none)}break;").Append(Trail(token));
        }
        if (none >= 0 && !map.Refused.ContainsKey(none)) map.Arm("switch", w, none, "none", "no case matched");
        return text.ToString();
    }

    string Section(SwitchSectionSyntax c)
    {
        var whole = (SwitchStatementSyntax)c.Parent!;
        var text = new StringBuilder();
        foreach (var l in c.Labels) text.Append(Render(l));
        var probe = map.Number(c, "case");
        var before = "";
        if (map.Accepts(c, probe))
        {
            var only = c.Labels.Count == 1 && c.Labels[0] is DefaultSwitchLabelSyntax;
            map.Arm("switch", whole, probe, only ? "default" : $"case-{whole.Sections.IndexOf(c)}", string.Join(", ", c.Labels.Select(l => Label(l, l.ColonToken))));
            before = Hit(probe);
        }
        foreach (var s in c.Statements) { text.Append(Listed(s, before)); before = ""; }
        return text.ToString();
    }

    /// <summary>A label's text on one line, without the token it ends with.</summary>
    static string Label(SyntaxNode n, SyntaxToken end = default) =>
        string.Join(' ', n.DescendantTokens().Where(t => t != end).Aggregate("", (text, t) => text + t.Text + (t.HasTrailingTrivia || t.GetNextToken().HasLeadingTrivia ? " " : "")).Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries));

    // ---- expression bodies

    static string Body(string text, ExpressionSyntax e, bool returns) => e is ThrowExpressionSyntax || !returns ? text + ";" : "return " + text + ";";

    string? Entered(SyntaxNode owner, ExpressionSyntax e)
    {
        var probe = map.Number(e, "body");
        if (!map.Accepts(e, probe)) return null;
        map.Statements[probe] = e.Span;
        return $"{Function(owner, e)} {Hit(probe)}";
    }

    string? Arrow(ArrowExpressionClauseSyntax a)
    {
        var outer = own;
        var e = a.Expression;
        if (Owner(a.Parent) is not { } m || Entered(a.Parent!, e) is not { } probe) return null;
        DropSemicolon(a.Parent!);
        var get = a.Parent is PropertyDeclarationSyntax or IndexerDeclarationSyntax;
        var text = Lead(a.ArrowToken) + (get ? " { get {" : " {") + probe + Trail(a.ArrowToken) + Lead(e) + Body(Core(e), e, Returns(m)) + (get ? " } }" : " }") + Trail(e);
        own = outer;
        return text;
    }

    string? Lambda(AnonymousFunctionExpressionSyntax f)
    {
        var e = f.ExpressionBody!;
        if (Owner(f) is not { } m || Entered(f, e) is not { } probe) return null;
        var text = new StringBuilder();
        foreach (var c in f.ChildNodesAndTokens())
            text.Append(c.IsToken ? Token(c.AsToken()) : c.AsNode() != e ? Render(c.AsNode()!) : Lead(e) + " {" + probe + Body(Core(e), e, Returns(m)) + " }" + Trail(e));
        return text.ToString();
    }

    string? Initializer(EqualsValueClauseSyntax e)
    {
        var field = e.Parent is VariableDeclaratorSyntax { Parent.Parent: BaseFieldDeclarationSyntax };
        if (!field && e.Parent is not PropertyDeclarationSyntax || e.Value is InitializerExpressionSyntax) return null;
        if (Model.GetTypeInfo(e.Value).ConvertedType is not { } type || !IsPassable(type)) return null;
        var probe = map.Number(e.Value, "initializer");
        if (!map.Accepts(e.Value, probe)) return null;
        map.Statements[probe] = e.Value.Span;
        return Token(e.EqualsToken) + Lead(e.Value) + $" {S}V{Argument(type)}({S}K({Numbers.Mark(probe)}, {Own}), {Passed(type, Core(e.Value))})" + Trail(e.Value);
    }

    string? ExpressionArm(SwitchExpressionArmSyntax a)
    {
        var whole = (SwitchExpressionSyntax)a.Parent!;
        var probe = map.Number(a, "case");
        if (!map.Accepts(a, probe)) return null;
        map.Arm("switch", whole, probe, $"case-{whole.Arms.IndexOf(a)}", Label(a.Pattern) + (a.WhenClause == null ? "" : " " + Label(a.WhenClause)));
        map.Statements[probe] = a.Expression.Span;
        var text = new StringBuilder();
        foreach (var c in a.ChildNodesAndTokens())
        {
            if (c.IsToken) { text.Append(Token(c.AsToken())); continue; }
            var n = c.AsNode()!;
            if (n != a.Expression) text.Append(Render(n));
            else if (n is ThrowExpressionSyntax x) text.Append(Lead(n)).Append($" throw {S}V<global::System.Exception>({S}K({Numbers.Mark(probe)}, {Own}), {Core(x.Expression)})").Append(Trail(n));
            else text.Append(Lead(n)).Append($" {S}P({Numbers.Mark(probe)}, {Own}) ? ({Fixed(a.Expression)}) : throw null").Append(Trail(n));
        }
        return text.ToString();
    }

    /// <summary>A constant becomes a type that has room for it by itself, but not as a part of something else.</summary>
    string Fixed(ExpressionSyntax e)
    {
        var (own, to) = (Model.GetTypeInfo(e).Type, Model.GetTypeInfo(e).ConvertedType);
        return own != null && to != null && Model.GetConstantValue(e).HasValue && !SymbolEqualityComparer.Default.Equals(own, to) && Argument(to) is { Length: > 0 } name
            ? $"({name[1..^1]})({Core(e)})" : Core(e);
    }

    // ---- null

    /// <summary>`value ?? other` and `value?.Member`: whether the value was null.</summary>
    string? Checked(ExpressionSyntax whole, ExpressionSyntax value, string kind)
    {
        if (value is ThisExpressionSyntax or BaseExpressionSyntax || Model.GetTypeInfo(value).Type is not { } type || !IsPassable(type)) return null;
        // The second link of `a?.b?.c` starts with a dot: it is no expression of its own, but a method can follow it.
        var isLink = value.GetFirstToken().Parent is MemberBindingExpressionSyntax or BracketedArgumentListSyntax { Parent: ElementBindingExpressionSyntax };
        if (isLink && type is IDynamicTypeSymbol)
        {
            map.Limitations[(whole.Span, "csharp-dynamic")] = "no method can follow a dynamic value without being looked up in it as the program runs";
            return null;
        }
        var isNull = map.Number(whole, kind, 0, 2);
        if (!map.Accepts(whole, isNull, 2)) return null;
        map.Arm(kind, whole, isNull, "null", "null");
        map.Arm(kind, whole, isNull + 1, "value", "not null");
        if (isLink) return Lead(value) + $"{Core(value)}.__supercov({Numbers.Mark(isNull)}, {Own})" + Trail(value);
        return Lead(value) + " " + Returned(type, $"{S}N({Numbers.Mark(isNull)}, {Passed(type, Core(value))}, {Own})") + Trail(value);
    }

    /// <summary>`a ??= b`: whether it assigned.</summary>
    string? Assigned(AssignmentExpressionSyntax a)
    {
        if (a.Right is ThrowExpressionSyntax || Model.GetTypeInfo(a.Right).ConvertedType is not { } type || !IsPassable(type) || Model.GetTypeInfo(a).Type is not { } result || !IsPassable(result)) return null;
        var assigned = map.Number(a, "logical-assignment", 0, 2);
        if (!map.Accepts(a, assigned, 2)) return null;
        map.Arm("logical-assignment", a, assigned, "assigned", "null, assigned");
        map.Arm("logical-assignment", a, assigned + 1, "kept", "not null, kept");
        var (number, ran) = (Numbers.Mark(assigned), $"__supercovRan{assigned}");
        var assign = $"{Core(a.Left)}{Trail(a.Left)}{Token(a.OperatorToken)}{Lead(a.Right)} {S}V{Argument(type)}({S}Y({number}, out {ran}, {Own}), {Passed(type, Core(a.Right))})";
        var call = $"{S}W({number}, {S}Z(out bool {ran}), {Passed(result, assign)}, {ran}, {Own})";
        return Lead(a) + " " + (IsStatement(a) ? call : Returned(result, call)) + Trail(a);
    }

    /// <summary>Whether no one reads an expression's value: only then may it not be a cast.</summary>
    bool IsStatement(ExpressionSyntax e) => e.Parent switch
    {
        ExpressionStatementSyntax => true,
        ForStatementSyntax f => f.Condition != e,
        ArrowExpressionClauseSyntax a => Owner(a.Parent) is { } m && !Returns(m),
        AnonymousFunctionExpressionSyntax f => Owner(f) is { } m && !Returns(m),
        _ => false,
    };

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

    // ---- decisions

    /// <summary>What an expression decides, where it is the condition of something.</summary>
    static string? Condition(ExpressionSyntax e) => e.Parent switch
    {
        IfStatementSyntax x when x.Condition == e => "if",
        WhileStatementSyntax x when x.Condition == e => "while",
        DoStatementSyntax x when x.Condition == e => "do-while",
        ForStatementSyntax x when x.Condition == e => "for",
        ConditionalExpressionSyntax x when x.Condition == e => "ternary",
        WhenClauseSyntax or CatchFilterClauseSyntax => "when",
        _ => null,
    };

    static bool Joins(SyntaxNode? n) => n is ParenthesizedExpressionSyntax || n != null && n.Kind() is SyntaxKind.LogicalNotExpression or SyntaxKind.LogicalAndExpression or SyntaxKind.LogicalOrExpression;

    bool IsDecision(ExpressionSyntax e)
    {
        if (taken.Contains(e) || Model.GetConstantValue(e).HasValue) return false;
        if (Condition(e) != null) return true;
        if (e.Kind() is not (SyntaxKind.LogicalAndExpression or SyntaxKind.LogicalOrExpression)) return false;
        var top = e;
        while (Joins(top.Parent))
        {
            top = (ExpressionSyntax)top.Parent!;
            if (top is BinaryExpressionSyntax) return false;
        }
        if (Condition(top) != null) return false;
        if (Model.GetTypeInfo(e).Type is { SpecialType: SpecialType.System_Boolean }) return true;
        // The value is of another type, and what decides it is not to be seen from outside.
        map.Limitations[(e.Span, "csharp-decision-of-another-type")] = OtherOperators;
        return false;
    }

    const string OtherOperators = "`&&` and `||` are not C#'s own here: a type defines them, or a value is dynamic";

    /// <summary>Whether each `&&`, `||` and `!` is C#'s own, so that it can be written as a choice.</summary>
    bool IsPlain(ExpressionSyntax e) => !e.DescendantNodesAndSelf(x => x == e || Joins(x)).Any(n => Joins(n) && n is not ParenthesizedExpressionSyntax
        && (Model.GetTypeInfo(n).Type is not { SpecialType: SpecialType.System_Boolean } || Model.GetSymbolInfo(n).Symbol is IMethodSymbol { MethodKind: MethodKind.UserDefinedOperator }));

    /// <summary>How many ways lead to true, and how many to false.</summary>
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

    /// <summary>The conditions, and how many times each is written when every way is written out.</summary>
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

    /// <summary>Whether it takes several lines even when everything that can be is written on one.</summary>
    static bool SpansLines(SyntaxNode n) => n.DescendantTokens().Any(t => t.Text.Contains('\n') && t.Kind() is not (SyntaxKind.StringLiteralToken or SyntaxKind.MultiLineRawStringLiteralToken));

    /// <summary>
    /// A decision as nested choices, `((a) ? ((b) ? true : false) : false)`, with a probe at each end: which end was reached
    /// tells the value of every condition on the way.
    /// </summary>
    string? Decide(ExpressionSyntax e)
    {
        // A single condition is its own leaf.
        taken.Add(e);
        var leaves = new List<(ExpressionSyntax Leaf, long Times)>();
        Leaves(e, 1, leaves);
        var (yes, no) = Ends(e);
        string? only = null;
        if (!IsPlain(e)) only = OtherOperators;
        else if (leaves.Count > MostConditions) only = $"it has {leaves.Count} conditions, more than the {MostConditions} Supercov tells apart";
        else if (yes + no > MostEnds) only = $"{leaves.Count} conditions lead to {yes + no} ends, more than the {MostEnds} Supercov tells apart";
        // A variable can be declared once only, and text on several lines written once only.
        else if (leaves.Any(l => l.Times > 1 && (Declares(l.Leaf) || SpansLines(l.Leaf)))) only = "a condition that would be written twice declares a variable or spans lines";
        else if (map.Against(map.Number(e, "end", 0, (int)(yes + no)), (int)(yes + no)) is { } why) only = $"the code does not compile with a probe at each end: {why}";
        var first = only == null ? map.Number(e, "end") : map.Number(e, "whole end", 0, 2);
        if (only != null)
        {
            if (!map.Accepts(e, first, 2)) return Node(e);
            // What a type's own `&&` does with its values is the type's to say: it is no decision that was missed.
            var kind = only == OtherOperators ? "csharp-decision-of-another-type" : "csharp-decision-kept-whole";
            if (leaves.Count > 1) map.Limitations[(e.Span, kind)] = only + "; only the outcome is measured";
            leaves = [(e, 1)];
        }
        Flat++;
        var texts = leaves.Select(l => Render(l.Leaf)).ToList();
        Flat--;
        var d = new Decision(Condition(e) ?? "value", e.Span) { Conditions = [.. leaves.Select(l => l.Leaf.Span)] };
        string End(bool outcome, int[] values)
        {
            var probe = first + d.Ends.Count;
            d.Ends.Add((probe, outcome, values));
            // The constant tells the compiler that a variable the condition sets is set after it.
            return outcome ? $"({S}P({Numbers.Mark(probe)}, {Own}) || true)" : $"({S}P({Numbers.Mark(probe)}, {Own}) && false)";
        }
        string Leaf(int i, int[] values, Func<int[], string> t, Func<int[], string> f)
        {
            int[] With(int value) { var known = (int[])values.Clone(); known[i] = value; return known; }
            return $"(({texts[i]}) ? {t(With(1))} : {f(With(0))})";
        }
        string Build(ExpressionSyntax x, int[] values, Func<int[], string> t, Func<int[], string> f)
        {
            switch (x)
            {
                case ParenthesizedExpressionSyntax q: return Build(q.Expression, values, t, f);
                case PrefixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.LogicalNotExpression): return Build(u.Operand, values, f, t);
                case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalAndExpression): return Build(b.Left, values, q => Build(b.Right, q, t, f), f);
                case BinaryExpressionSyntax b when b.IsKind(SyntaxKind.LogicalOrExpression): return Build(b.Left, values, t, q => Build(b.Right, q, t, f));
            }
            return Leaf(leaves.FindIndex(l => l.Leaf == x), values, t, f);
        }
        string True(int[] values) => End(true, values);
        string False(int[] values) => End(false, values);
        var none = Enumerable.Repeat(-1, leaves.Count).ToArray();
        var text = only != null ? Leaf(0, none, True, False) : Build(e, none, True, False);
        map.Decisions[e.Span] = d;
        return Lead(e) + text + (Flat > 0 ? "" : Rest(e, Lines(text))) + Trail(e);
    }

    /// <summary>The lines that an expression takes and `taken` of which its one line of code has: empty, but for each `#if`, `#else` and `#endif` in it with what they leave out.</summary>
    string Rest(ExpressionSyntax e, int taken)
    {
        var kept = e.DescendantTrivia().Where(t => (t.IsDirective || t.IsKind(SyntaxKind.DisabledTextTrivia)) && e.Span.Contains(t.Span)).Select(t => t.FullSpan).ToList();
        var (first, last) = (Text.Lines.IndexOf(e.SpanStart), Text.Lines.IndexOf(e.Span.End));
        var text = new StringBuilder();
        for (var line = first + 1 + taken; line <= last; line++)
        {
            var span = Text.Lines[line].Span;
            text.Append('\n').Append(kept.Any(k => k.OverlapsWith(span)) ? Text.ToString(span) : "");
        }
        return text.ToString();
    }
}
