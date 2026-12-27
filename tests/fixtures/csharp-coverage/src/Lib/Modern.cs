using System.Diagnostics.CodeAnalysis;
using System.Linq.Expressions;
using System.Runtime.CompilerServices;

namespace Lib;

public record Point(int X, int Y = 2)
{
    public int Sum => X + Y;
    public bool IsOrigin => this is { X: 0, Y: 0 };
}

public readonly record struct Range2(int From, int To)
{
    public int Size { get; } = To > From ? To - From : 0;
}

public enum Kind { One, Two = 2, Three }

public interface IGreeter
{
    string Name { get; }
    string Greet() => $"hello {Name}";
}

public sealed class Greeter(string? name) : IGreeter
{
    readonly string name = name ?? "nobody";
    public string Name => name;
    public required string Mood { get; init; }
}

public static class Modern
{
    public static string Describe(object? value) => value switch
    {
        null => "null",
        int n when n > 10 && n % 2 == 0 => $"big even {n:0}",
        int n => $"{n}",
        string { Length: > 3 } s => s.Trim(),
        Point (var x, _) => $"point {x}",
        Kind.One or Kind.Two => "low kind",
        _ => throw new ArgumentException($"what is {value}?", nameof(value)),
    };

    public static async Task<int> Work(int n, CancellationToken cancel = default)
    {
        await Task.Yield();
        var total = 0;
        await foreach (var i in Numbers(n).WithCancellation(cancel)) total += i;
        var more = await Task.Run(() => total > 3 ? total * 2 : total, cancel);
        Func<Task> last = async () => { await Task.Delay(1, cancel); total++; };
        await last();
        Func<int, Task<int>> next = async x => await Task.FromResult(x + 1);
        return await next(more) + total;
    }

    static async IAsyncEnumerable<int> Numbers(int n, [EnumeratorCancellation] CancellationToken cancel = default)
    {
        for (var i = 0; i < n; i++) { await Task.Yield(); yield return i; }
    }

    public static int Spans(ReadOnlySpan<char> text, Span<int> into)
    {
        var count = 0;
        foreach (var c in text) if (char.IsDigit(c) && count < into.Length) into[count++] = c - '0';
        ref var first = ref At(into, 0);
        first = first > 5 ? 5 : first;
        Span<byte> bytes = stackalloc byte[4];
        bytes[0] = (byte)count;
        return bytes[0] + into[0];
    }

    static ref int At(Span<int> of, int index) => ref of[index];

    public static unsafe int Sum(int[] items)
    {
        var sum = 0;
        fixed (int* p = items)
            for (var i = 0; i < items.Length; i++)
                sum += *(p + i);
        return checked(sum);
    }

    public static string? Assign(string? value, Dictionary<string, List<int>> lists, string key)
    {
        value ??= "default";
        List<int>? list = lists.GetValueOrDefault(key);
        (list ??= []).Add(value.Length);
        lists[key] = list;
        string? nothing = null;
        nothing ??= lists.Count > 1 ? null : "alone";
        return nothing;
    }

    public static bool Both([NotNullWhen(true)] string? a, string? b, out int length)
    {
        if (a is { Length: > 0 } && b is { Length: var n } && n > 1) { length = a.Length + n; return true; }
        length = a?.Length ?? 0;
        return false;
    }

    public static string Checked(string? text, int number)
    {
        ArgumentNullException.ThrowIfNull(text);
        ArgumentOutOfRangeException.ThrowIfGreaterThan(number > 5 && text.Length > 0 ? 6 : number, 5);
        return text;
    }

    public static string Told(bool what, [CallerArgumentExpression(nameof(what))] string? text = null) => $"{text} is {what}";

    public static string Tell(int a, int b) => Told(a > 1 && b > 1);

    public static Expression<Func<int, bool>> Tree() => n => n > 3 && n < 9;

    public static string Lines(int n)
    {
        var text = $$"""
            {
              "n": {{(n > 1 ? n : 0)}},
              "list": [{{string.Join(", ", Enumerable.Range(0, n).Select(i => i > 1 ? i : -i))}}]
            }
            """;
        var other = @"one ""line""
and another";
        return n > 0 ||
            text.Length > 1000 // never
            ? text : other;
    }

    public static dynamic Anything(dynamic value)
    {
        if (value > 3 && value < 9) return value + 1;
        return value?.ToString() ?? "null";
    }

    static readonly dynamic Default = "none";

    public static string Dynamic(dynamic? value)
    {
        value ??= Default;
        bool both = value.Length > 1 && value != "none";
        return both ? value : value?.Length?.ToString() ?? "?";
    }

    public static int Tuples(IEnumerable<(string Name, int Count)> items)
    {
        var total = 0;
        foreach (var (name, count) in items) total += name.Length > 1 && count is > 0 and < 10 ? count : 0;
        var anonymous = items.Select(i => new { i.Name, Twice = i.Count * 2 }).FirstOrDefault(a => a.Twice > 2)?.Name;
        return anonymous == null ? -total : total;
    }

    public static T Largest<T>(IReadOnlyList<T> items) where T : IComparable<T>
    {
        if (items is []) throw new InvalidOperationException("nothing");
        var best = items[0];
        for (var i = 1; i < items.Count; i++) best = items[i].CompareTo(best) > 0 ? items[i] : best;
        return best;
        ;
    }

    public static int Local(int n)
    {
        if (n < 0) return Fail(n);
        var seen = new HashSet<int>();
        int Count(int x) => x <= 1 || !seen.Add(x) ? 1 : Count(x - 1) + Count(x - 2);
        static int Fail(int x) { throw new ArgumentOutOfRangeException(nameof(x)); }
        lock (seen) return Count(n);
    }

    public static string Jump(int n)
    {
        var steps = 0;
    again:
        steps++;
        if (steps < n) goto again;
        using var reader = new StringReader("a\nb");
        while (reader.ReadLine() is { } line && line != "z") steps++;
        return steps.ToString();
    }

    [ExcludeFromCodeCoverage]
    public static int Left(int n) => n > 1 ? 1 : 0;
}

public readonly struct Flag(bool on)
{
    readonly bool on = on;
    public static bool operator true(Flag f) => f.on;
    public static bool operator false(Flag f) => !f.on;
    public static Flag operator &(Flag a, Flag b) => new(a.on && b.on);
    public static Flag operator |(Flag a, Flag b) => new(a.on || b.on);

    public static int Count(Flag a, Flag b)
    {
        if (a && b) return 2;
        return a || b ? 1 : 0;
    }
}

public static class Table
{
    public static ulong Constant(int n) => n switch
    {
        0 => 1,
        _ => 2,
    };

    public static bool Both(int a, int b) =>
#if !NEVER
        a > 1 &&
#else
        a > 2 &&
#endif
        b > 1;
}
