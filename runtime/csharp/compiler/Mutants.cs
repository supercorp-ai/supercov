using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

/// <summary>One change to a file's code, which a test should notice.</summary>
sealed class Mutant
{
    public required SyntaxNode Node;
    /// <summary>What replaces the node, on one line.</summary>
    public required string Text;
    public required string Mutator, Replacement;
    /// <summary>Whether it is in what sets a type up, which runs once.</summary>
    public bool Static;

    // In a build with switches: its number, how far out the choice is made (0 around an expression, 1 a statement, 2 a block),
    // around what, and why it is not in the build.
    public int Number, Level;
    public SyntaxNode? Host;
    public string? Dropped;

    public bool Removes => Text is "{}" or ";";

    /// <summary>Whether it is in a query, which runs when what it finds is asked for and not where it is written.</summary>
    public bool Deferred => Node.Ancestors().TakeWhile(a => a is not (MemberDeclarationSyntax or AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax)).Any(a => a is QueryExpressionSyntax);

    /// <summary>The operator that another takes the place of.</summary>
    public SyntaxToken? Operator => Node switch
    {
        BinaryExpressionSyntax b => b.OperatorToken,
        AssignmentExpressionSyntax a => a.OperatorToken,
        _ => null,
    };
}

/// <summary>Finds the same mutants as Stryker.NET's Standard level.</summary>
sealed class Finder(SemanticModel model)
{
    readonly List<Mutant> found = [];

    /// <summary>Code that has no mutants.</summary>
    bool Skips(SyntaxNode n) => Renderer.HasNoCode(n) || Renderer.IsExcluded(n, model);

    /// <summary>A file's mutants, in the order of its code. A block is removed only where nothing inside it changes: those say more.</summary>
    public static List<Mutant> Find(SyntaxTree tree, SemanticModel model)
    {
        var finder = new Finder(model);
        // Nearly no file has such a comment, and to look for one before every node takes long.
        finder.says = tree.ToString().Contains("stryker", StringComparison.OrdinalIgnoreCase);
        finder.Walk(tree.GetRoot(), new Off());
        var starts = finder.found.Where(m => m.Node is not BlockSyntax).Select(m => m.Node.SpanStart).Order().ToArray();
        bool Holds(TextSpan block)
        {
            var at = Array.BinarySearch(starts, block.Start);
            if (at < 0) at = ~at;
            return at < starts.Length && starts[at] < block.End;
        }
        // Of blocks alone, the innermost: the others hold it.
        var blocks = finder.found.Where(m => m.Node is BlockSyntax).Select(m => m.Node.Span).ToArray();
        return finder.found.Where(m => m.Node is not BlockSyntax || !Holds(m.Node.Span) && !blocks.Any(b => b != m.Node.Span && m.Node.Span.Contains(b))).ToList();
    }

    // ---- `// Stryker disable once String: reason`

    /// <summary>The mutators that are off, in one block or member.</summary>
    sealed class Off { public string[] Names = []; }

    bool says;
    Off off = new();

    void Walk(SyntaxNode n, Off around)
    {
        if (Skips(n)) return;
        // What a comment says goes for the rest of the block or member it is in.
        if (n is BlockSyntax or MemberDeclarationSyntax and not GlobalStatementSyntax or AccessorDeclarationSyntax or AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax or ConstructorInitializerSyntax)
            around = new Off { Names = around.Names };
        if (says) foreach (var comment in n.GetFirstToken(true).GetPreviousToken(true).TrailingTrivia.Concat(n.GetLeadingTrivia())) around = Told(comment.ToString(), around);
        off = around;
        Visit(n);
        foreach (var child in n.ChildNodes()) Walk(child, around);
    }

    static readonly Regex Comment = new(@"^\s*(//\s*Stryker(.*))|(/\*\s*Stryker(.*[^\*][^\\])\*/\s*)$", RegexOptions.IgnoreCase);
    static readonly Regex Command = new(@"^\s*(disable|restore)\s*(once|)\s*([^:]*)\s*:?(.*)$", RegexOptions.IgnoreCase);
    static readonly string[] Every = ["statement", "arithmetic", "block", "equality", "boolean", "logical", "assignment", "unary", "update", "checked", "linq", "string", "bitwise", "initializer", "regex", "nullcoalescing", "math", "stringmethod", "conditional", "collectionexpression"];

    /// <summary>What is off after a comment: with `once` for one node, and else from there on.</summary>
    static Off Told(string comment, Off around)
    {
        var found = Comment.Match(comment);
        if (!found.Success) return around;
        var command = Command.Match((found.Groups[1].Success ? found.Groups[2] : found.Groups[4]).Value);
        if (!command.Success) return around;
        var named = command.Groups[3].Value.Trim().ToLowerInvariant();
        // A name Stryker.NET does not know is the first of its own.
        var names = named == "all" ? Every : named.Split(',').Select(n => Every.Contains(n.Trim()) ? n.Trim() : Every[0]).ToArray();
        var told = command.Groups[2].Length > 0 ? new Off { Names = around.Names } : around;
        told.Names = command.Groups[1].Value.ToLowerInvariant() == "disable" ? names : told.Names.Except(names).ToArray();
        return told;
    }

    /// <summary>What Stryker.NET's comments call a mutator.</summary>
    static string Called(string mutator, string replacement) => mutator switch
    {
        "CallExpression" or "JumpStatement" => "statement",
        "ArithmeticOperator" => "arithmetic",
        "BlockStatement" => "block",
        "EqualityOperator" => "equality",
        "BooleanLiteral" => "boolean",
        "ConditionalExpression" => replacement == "negated" ? "boolean" : "conditional",
        "LogicalOperator" => "logical",
        "AssignmentOperator" => "assignment",
        "UnaryOperator" => "unary",
        "UpdateOperator" => "update",
        "CheckedExpression" => "checked",
        "MethodExpression" => "linq",
        "StringLiteral" => "string",
        "BitwiseOperator" => "bitwise",
        "CoalesceOperator" => "nullcoalescing",
        _ => "initializer",
    };

    static readonly Dictionary<SyntaxKind, (string Name, string[] To)> Binary = new()
    {
        [SyntaxKind.AddExpression] = ("ArithmeticOperator", ["-"]), [SyntaxKind.SubtractExpression] = ("ArithmeticOperator", ["+"]),
        [SyntaxKind.MultiplyExpression] = ("ArithmeticOperator", ["/"]), [SyntaxKind.DivideExpression] = ("ArithmeticOperator", ["*"]), [SyntaxKind.ModuloExpression] = ("ArithmeticOperator", ["*"]),
        [SyntaxKind.GreaterThanExpression] = ("EqualityOperator", ["<", ">="]), [SyntaxKind.LessThanExpression] = ("EqualityOperator", [">", "<="]),
        [SyntaxKind.GreaterThanOrEqualExpression] = ("EqualityOperator", ["<", ">"]), [SyntaxKind.LessThanOrEqualExpression] = ("EqualityOperator", [">", "<"]),
        [SyntaxKind.EqualsExpression] = ("EqualityOperator", ["!="]), [SyntaxKind.NotEqualsExpression] = ("EqualityOperator", ["=="]),
        [SyntaxKind.LogicalAndExpression] = ("LogicalOperator", ["||"]), [SyntaxKind.LogicalOrExpression] = ("LogicalOperator", ["&&"]),
        [SyntaxKind.LeftShiftExpression] = ("BitwiseOperator", [">>", ">>>"]), [SyntaxKind.RightShiftExpression] = ("BitwiseOperator", ["<<", ">>>"]), [SyntaxKind.UnsignedRightShiftExpression] = ("BitwiseOperator", ["<<", ">>"]),
        [SyntaxKind.BitwiseOrExpression] = ("BitwiseOperator", ["&"]), [SyntaxKind.BitwiseAndExpression] = ("BitwiseOperator", ["|"]),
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

    void Add(SyntaxNode n, string text, string mutator, string replacement)
    {
        if (off.Names.Length > 0 && off.Names.Contains(Called(mutator, replacement))) return;
        for (var i = found.Count - 1; i >= 0 && found[i].Node == n; i--) if (found[i].Text == text) return;
        found.Add(new Mutant { Node = n, Text = text, Mutator = mutator, Replacement = replacement, Static = IsStatic(n) });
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
            case InterpolatedStringExpressionSyntax s when s.Contents.Count > 0: Add(s, "$\"\"", "StringLiteral", "empty"); break;
            case AssignmentExpressionSyntax a: OnAssignment(a); break;
            case PrefixUnaryExpressionSyntax u: OnPrefix(u); break;
            case PostfixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.PostIncrementExpression): Add(u, Line(u.Operand) + "--", "UpdateOperator", "--"); break;
            case PostfixUnaryExpressionSyntax u when u.IsKind(SyntaxKind.PostDecrementExpression): Add(u, Line(u.Operand) + "++", "UpdateOperator", "++"); break;
            case CheckedExpressionSyntax c when c.IsKind(SyntaxKind.CheckedExpression): Add(c, Line(c.Expression), "CheckedExpression", "removed"); break;
            case ConditionalExpressionSyntax c when !c.Condition.DescendantNodes().OfType<DeclarationPatternSyntax>().Any():
                Add(c, $"(true ? {Line(c.WhenTrue)} : {Line(c.WhenFalse)})", "ConditionalExpression", "true");
                Add(c, $"(false ? {Line(c.WhenTrue)} : {Line(c.WhenFalse)})", "ConditionalExpression", "false");
                break;
            case IsPatternExpressionSyntax { Pattern: UnaryPatternSyntax not } p: Add(p, $"{Line(p.Expression)} is {Line(not.Pattern)}", "EqualityOperator", "is"); break;
            // `is A or B` stays as it is; what is in it does not.
            case IsPatternExpressionSyntax { Pattern: not BinaryPatternSyntax } p: Add(p, $"{Line(p.Expression)} is not {Line(p.Pattern)}", "EqualityOperator", "is not"); break;
            case BinaryPatternSyntax p: Add(p, Line(p.Left) + (p.IsKind(SyntaxKind.AndPattern) ? " or " : " and ") + Line(p.Right), "LogicalOperator", p.IsKind(SyntaxKind.AndPattern) ? "or" : "and"); break;
            case RelationalPatternSyntax p:
                foreach (var to in p.OperatorToken.Kind() switch { SyntaxKind.LessThanEqualsToken or SyntaxKind.GreaterThanEqualsToken => new[] { ">", "<" }, SyntaxKind.LessThanToken => [">", "<="], _ => ["<", ">="] })
                    Add(p, to + " " + Line(p.Expression), "EqualityOperator", to);
                break;
            case MemberAccessExpressionSyntax m: OnMember(m, m.Name, Line(m.Expression) + "."); break;
            case MemberBindingExpressionSyntax m: OnMember(m, m.Name, "."); break;
            case InvocationExpressionSyntax i: OnInvocation(i); break;
            case BlockSyntax b: OnBlock(b); break;
            case StatementSyntax s: OnStatement(s); break;
            case InitializerExpressionSyntax { Expressions.Count: > 0 } i when i.IsKind(SyntaxKind.ArrayInitializerExpression) && i.Parent is not (ArrayCreationExpressionSyntax or ImplicitArrayCreationExpressionSyntax or StackAllocArrayCreationExpressionSyntax or ImplicitStackAllocArrayCreationExpressionSyntax or InitializerExpressionSyntax):
                Add(i, "{ }", "ArrayDeclaration", "{ }"); break;
            // Those that name no type, `new() { … }` and `new[] { … }`, stay as they are.
            case ObjectCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o:
                Add(o, Without(o, o.Initializer!), o.Initializer!.IsKind(SyntaxKind.CollectionInitializerExpression) ? "ArrayDeclaration" : "ObjectLiteral", "{ }"); break;
            case ArrayCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o: Add(o, Without(o, o.Initializer!), "ArrayDeclaration", "{ }"); break;
            case StackAllocArrayCreationExpressionSyntax { Initializer.Expressions.Count: > 0 } o: Add(o, Without(o, o.Initializer!), "ArrayDeclaration", "{ }"); break;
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
                if (nullable) Add(b, $"{r} ?? {l}", "CoalesceOperator", "swapped");
                Add(b, r, "CoalesceOperator", "right");
            }
            if (nullable || b.Right.IsKind(SyntaxKind.CollectionExpression)) Add(b, l, "CoalesceOperator", "left");
            return;
        }
        if (b.IsKind(SyntaxKind.ExclusiveOrExpression))
        {
            var isBool = model.GetTypeInfo(b).Type?.SpecialType == SpecialType.System_Boolean;
            Add(b, isBool ? $"{l} == {r}" : $"~({l} ^ {r})", isBool ? "LogicalOperator" : "BitwiseOperator", isBool ? "==" : "~^");
            return;
        }
        if (!Binary.TryGetValue(b.Kind(), out var to)) return;
        // Without types: only when a side is a string literal. With them, joining strings has no minus at all.
        if (b.IsKind(SyntaxKind.AddExpression) && (IsString(b.Left) || IsString(b.Right) || model.GetTypeInfo(b).Type?.SpecialType == SpecialType.System_String)) return;
        foreach (var op in to.To) Add(b, $"{l} {op} {r}", to.Name, op);
    }

    bool MaybeNull(ExpressionSyntax e)
    {
        var t = model.GetTypeInfo(e);
        return t.ConvertedType is { TypeKind: TypeKind.Error or TypeKind.Unknown } || t.Nullability.FlowState == NullableFlowState.MaybeNull;
    }

    void OnLiteral(LiteralExpressionSyntax l)
    {
        if (l.IsKind(SyntaxKind.TrueLiteralExpression)) Add(l, "false", "BooleanLiteral", "false");
        else if (l.IsKind(SyntaxKind.FalseLiteralExpression)) Add(l, "true", "BooleanLiteral", "true");
        else if (l.IsKind(SyntaxKind.StringLiteralExpression))
        {
            if (l.Parent?.Parent?.Parent is ObjectCreationExpressionSyntax o && o.Type.ToString() is "Regex" or "System.Text.RegularExpressions.Regex" or "Guid" or "System.Guid") return;
            Add(l, l.Token.ValueText == "" ? "\"Stryker was here!\"" : "\"\"", "StringLiteral", l.Token.ValueText == "" ? "Stryker was here!" : "empty");
        }
    }

    void OnAssignment(AssignmentExpressionSyntax a)
    {
        if (!Assign.TryGetValue(a.Kind(), out var to)) return;
        if (a.IsKind(SyntaxKind.AddAssignmentExpression) && (IsString(a.Right) || model.GetTypeInfo(a.Left).Type?.SpecialType == SpecialType.System_String)) return;
        foreach (var op in to) Add(a, $"{Line(a.Left)} {op} {Line(a.Right)}", "AssignmentOperator", op);
    }

    void OnPrefix(PrefixUnaryExpressionSyntax u)
    {
        var x = Line(u.Operand);
        switch (u.Kind())
        {
            case SyntaxKind.UnaryMinusExpression: Add(u, "+" + x, "UnaryOperator", "+"); break;
            case SyntaxKind.UnaryPlusExpression: Add(u, "-" + x, "UnaryOperator", "-"); break;
            case SyntaxKind.PreIncrementExpression: Add(u, "--" + x, "UpdateOperator", "--"); break;
            case SyntaxKind.PreDecrementExpression: Add(u, "++" + x, "UpdateOperator", "++"); break;
            case SyntaxKind.BitwiseNotExpression: Add(u, x, "UnaryOperator", "removed"); break;
            case SyntaxKind.LogicalNotExpression: Add(u, x, "BooleanLiteral", "removed"); break;
        }
    }

    void OnMember(ExpressionSyntax access, SimpleNameSyntax name, string before)
    {
        if (access is MemberAccessExpressionSyntax { Expression: PredefinedTypeSyntax { Keyword.ValueText: "string" } } && name.Identifier.ValueText == "Empty")
            Add(access, "\"Stryker was here!\"", "StringLiteral", "Stryker was here!");
        if (access.Parent is not InvocationExpressionSyntax call || call.Expression != access) return;
        if (!Linq.TryGetValue(name.Identifier.ValueText, out var to) || NeedsArgument.Contains(to) && call.ArgumentList.Arguments.Count == 0) return;
        Add(access, before + to, "MethodExpression", to);
    }

    void OnInvocation(InvocationExpressionSyntax i)
    {
        if (i.Expression is not MemberAccessExpressionSyntax { Expression: PredefinedTypeSyntax { Keyword.ValueText: "string" } } m || i.ArgumentList.Arguments.Count == 0) return;
        var name = m.Name.Identifier.ValueText;
        if (!name.StartsWith("IsNullOr")) return;
        var x = Line(i.ArgumentList.Arguments[0].Expression);
        Add(i, $"({x} != null)", "StringLiteral", "!= null");
        Add(i, $"({x} != \"\")", "StringLiteral", "!= \"\"");
        if (name == "IsNullOrWhiteSpace") Add(i, $"({x}.Trim() != \"\")", "StringLiteral", "Trim() != \"\"");
    }

    void OnCondition(ExpressionSyntax e)
    {
        if (e is IsPatternExpressionSyntax || !(e.Parent is IfStatementSyntax i && i.Condition == e || e.Parent is WhileStatementSyntax w && w.Condition == e)) return;
        var x = e;
        while (x is ParenthesizedExpressionSyntax p) x = p.Expression;
        if (x.Kind() is SyntaxKind.LogicalNotExpression or SyntaxKind.EqualsExpression or SyntaxKind.NotEqualsExpression) return;
        Add(e, $"!({Line(e)})", "ConditionalExpression", "negated");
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
        Add(b, "{}", "BlockStatement", "{}");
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
        Add(s, ";", s is ExpressionStatementSyntax ? "CallExpression" : "JumpStatement", "empty");
    }
}

sealed partial class Compile
{
    /// <summary>
    /// Writes the mutants of each file that has probes to `to`: for each file a row for each mutant, with where it starts and
    /// ends in the file, the same as line and column from 1, its mutator, what it does, whether it runs once, whether it is
    /// deferred, and where its operator is.
    /// </summary>
    public (int Code, string Said) List(string to)
    {
        var (original, why) = Project();
        if (original == null) return (1, why);
        var files = Own(original).Where(f => f.Left == null).AsParallel().AsOrdered().Select(f => (f.Tree, Mutants: Finder.Find(f.Tree, original.GetSemanticModel(f.Tree)))).ToList();
        using var file = File.Create(to);
        using var json = new Utf8JsonWriter(file);
        json.WriteStartObject();
        foreach (var (tree, mutants) in files)
        {
            json.WriteStartArray(tree.FilePath);
            foreach (var m in mutants)
            {
                var (at, lines, by) = (m.Node.Span, tree.GetLineSpan(m.Node.Span), m.Operator?.Span ?? new TextSpan(m.Node.SpanStart, 0));
                json.WriteStartArray();
                foreach (var number in new[] { at.Start, at.End, lines.StartLinePosition.Line + 1, lines.StartLinePosition.Character + 1, lines.EndLinePosition.Line + 1, lines.EndLinePosition.Character + 1 }) json.WriteNumberValue(number);
                json.WriteStringValue(m.Mutator);
                json.WriteStringValue(m.Replacement);
                json.WriteBooleanValue(m.Static);
                json.WriteBooleanValue(m.Deferred);
                json.WriteNumberValue(by.Start);
                json.WriteNumberValue(by.End);
                json.WriteEndArray();
            }
            json.WriteEndArray();
        }
        json.WriteEndObject();
        return (0, "");
    }
}
