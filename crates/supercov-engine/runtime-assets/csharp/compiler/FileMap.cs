using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using System.Threading;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Supercov.Compiler;

sealed class Branch(string kind, SyntaxNode whole)
{
    public readonly string Kind = kind;
    public readonly TextSpan At = whole.Span;
    public readonly int? Fallback = kind == "logical-value" && whole is BinaryExpressionSyntax binary
        ? binary.Right.SpanStart : null;
    public readonly List<(int Probe, string Key, string Label)> Arms = [];
}

/// <summary>A condition, or several joined by `&amp;&amp;` and `||`: which values lead to which end.</summary>
sealed class Decision(string kind, TextSpan at)
{
    public readonly string Kind = kind;
    public readonly TextSpan At = at;
    public TextSpan[] Conditions = [];
    /// <summary>For each condition 1, 0, or -1 where it is not looked at.</summary>
    public readonly List<(int Probe, bool Outcome, int[] Values)> Ends = [];
}

/// <summary>
/// What the probes of one file stand for. They are numbered from 0 within the file, so that files can be written at the same
/// time; a probe keeps its number when its file is written again.
/// </summary>
sealed class FileMap
{
    readonly Dictionary<(TextSpan, string, int), int> numbers = [];
    public int Count { get; private set; }
    /// <summary>Probes the compiler does not accept where they are, and what it says.</summary>
    public readonly Dictionary<int, string> Refused = [];
    public readonly Dictionary<int, (TextSpan At, string? Name)> Functions = [];
    public readonly Dictionary<int, TextSpan> Statements = [];
    public readonly Dictionary<(TextSpan, string), Branch> Branches = [];
    public readonly Dictionary<TextSpan, Decision> Decisions = [];
    public readonly Dictionary<(TextSpan At, string Kind), string> Limitations = [];

    /// <summary>The file is written again.</summary>
    public void Clear()
    {
        Functions.Clear();
        Statements.Clear();
        Branches.Clear();
        Decisions.Clear();
        Limitations.Clear();
    }

    /// <summary>The first of `size` numbers in a row for one part of a node.</summary>
    public int Number(SyntaxNode node, string kind, int part = 0, int size = 1)
    {
        if (!numbers.TryGetValue((node.Span, kind, part), out var number))
        {
            numbers[(node.Span, kind, part)] = number = Count;
            Count += size;
        }
        return number;
    }

    /// <summary>What the compiler says against the first of some probes that it refuses.</summary>
    public string? Against(int first, int size)
    {
        for (var number = first; number < first + size; number++)
            if (Refused.TryGetValue(number, out var why)) return why;
        return null;
    }

    /// <summary>Whether probes go in. Those that cannot are reported at the code they were for.</summary>
    public bool Accepts(SyntaxNode node, int first, int size = 1)
    {
        if (Against(first, size) is not { } why) return true;
        Limitations[(node.Span, "csharp-probe-refused")] = $"the code does not compile with a probe here: {why}";
        return false;
    }

    public void Arm(string kind, SyntaxNode whole, int probe, string key, string label)
    {
        if (!Branches.TryGetValue((whole.Span, kind), out var branch)) Branches[(whole.Span, kind)] = branch = new Branch(kind, whole);
        branch.Arms.Add((probe, key, label));
    }
}

/// <summary>
/// Which numbers a project's probes have among those of all projects. A project keeps its numbers from build to build while it
/// has no more probes than there is room for; the others need not be compiled again when it changes.
/// </summary>
static class Numbers
{
    // No character of any text (Unicode sets them aside for a program's own use): what stands between them is a number
    // within the file until the file's first number is known.
    const char Open = '\uFDD0', Close = '\uFDD1';
    public static string Mark(int number) => $"{Open}{number.ToString(CultureInfo.InvariantCulture)}{Close}";

    public static bool Holds(string text) => text.Contains(Open) || text.Contains(Close);

    public static string Write(string text, int first)
    {
        var written = new StringBuilder(text.Length);
        for (var from = 0; ;)
        {
            var at = text.IndexOf(Open, from);
            if (at < 0) return written.Append(text, from, text.Length - from).ToString();
            var end = text.IndexOf(Close, at);
            written.Append(text, from, at - from).Append((first + int.Parse(text.AsSpan(at + 1, end - at - 1), CultureInfo.InvariantCulture)).ToString(CultureInfo.InvariantCulture));
            from = end + 1;
        }
    }

    /// <summary>
    /// The first number of a project with `count` probes. `kept` is where the project notes which it has: good until Supercov
    /// has every project numbered again, which another stamp says.
    /// </summary>
    public static int First(string copy, string kept, int count)
    {
        var state = Path.Combine(copy, ".supercov", "csharp");
        var stamp = File.Exists(Path.Combine(state, "stamp")) ? File.ReadAllText(Path.Combine(state, "stamp")) : "";
        if (File.Exists(kept) && File.ReadAllText(kept).Split(' ', 3) is [var a, var b, var of] && of == stamp && int.TryParse(a, out var first) && int.TryParse(b, out var size) && count <= size) return first;
        size = count + count / 8 + 64;
        using (Alone(Path.Combine(state, "lock")))
        {
            var all = Path.Combine(state, "probes");
            first = File.Exists(all) && int.TryParse(File.ReadAllText(all), out var next) ? next : 0;
            // A test that starts now reads it.
            File.WriteAllText(all + ".new", (first + size).ToString(CultureInfo.InvariantCulture));
            File.Move(all + ".new", all, true);
            // Which of the numbers are still some project's, and which are given up.
            File.AppendAllText(Path.Combine(state, "given"), $"{size} {kept}\n");
        }
        Directory.CreateDirectory(Path.GetDirectoryName(kept)!);
        File.WriteAllText(kept, $"{first} {size} {stamp}");
        return first;
    }

    /// <summary>What one at a time holds, of the projects of a build with several compilers too.</summary>
    static FileStream Alone(string path)
    {
        // Each holds it for a moment: what lasts is no other compiler, and is an error like any other.
        for (var until = Environment.TickCount64 + 60_000; ;)
        {
            try { return new FileStream(path, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None); }
            catch (IOException error) when (error is not DirectoryNotFoundException && Environment.TickCount64 < until) { Thread.Sleep(1); }
        }
    }
}
