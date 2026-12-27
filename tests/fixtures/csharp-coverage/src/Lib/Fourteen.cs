namespace Lib;

/// <summary>What C# 13 and 14 brought.</summary>
public class Fourteen
{
    public string Name
    {
        get;
        set => field = value is { Length: > 0 } && value != "-" ? value : "nobody";
    } = "nobody";

    public int Turns { get; private set; }

    public Fourteen? Next { get; set; }

    public void operator +=(int turns)
    {
        if (turns > 0) Turns += turns;
    }

    public static int Total(params ReadOnlySpan<int> numbers)
    {
        var total = 0;
        foreach (var number in numbers) total += number > 9 || number < 0 ? 0 : number;
        return total;
    }

    public static string Rename(Fourteen? fourteen, string name)
    {
        fourteen?.Name = name;
        fourteen?.Next?.Turns += 2;
        return fourteen?.Name ?? "none";
    }

    static readonly Lock gate = new();

    public static int Guarded(int n)
    {
        lock (gate) return n > 1 ? n : 0;
    }

    delegate bool Reads(string text, out int number);

    public static int Read(string text)
    {
        Reads reads = (text, out number) => int.TryParse(text, out number) && number > 0;
        return reads(text, out var read) ? read : -1;
    }
}

public static class FourteenExtensions
{
    extension(string text)
    {
        public bool IsShort => text.Length < 3;

        public string Repeated(int times)
        {
            if (times < 1) return "";
            return string.Concat(Enumerable.Repeat(text, times));
        }
    }

    extension(Fourteen)
    {
        public static Fourteen Named(string name) => new() { Name = name };
    }
}
