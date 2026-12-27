namespace Lib;

/// <summary>What C# 15 brought.</summary>
public union Answer(int, string, bool);

public closed record Shape;
public record Circle(double Radius) : Shape;
public record Square(double Side) : Shape;

public static class Fifteen
{
    public static string Read(Answer answer) => answer switch
    {
        int n when n > 10 && n % 2 == 0 => "many",
        int n => $"{n}",
        string s => s,
        bool b => b ? "yes" : "no",
    };

    public static double Area(Shape shape) => shape switch
    {
        Circle(var radius) => 3 * radius * radius,
        Square(var side) => side * side,
    };

    /// <summary>The first number that has a partner after it with which it makes `sum`.</summary>
    public static int First(int[] numbers, int sum)
    {
        var (found, at) = (-1, 0);
    rows:
        foreach (var number in numbers)
        {
            at++;
            for (var i = at; ; i++)
            {
                if (i == numbers.Length) continue rows;
                if (number + numbers[i] != sum) continue;
                found = number;
                break rows;
            }
        }
        return found;
    }

    public static int Letters(string text)
    {
        var count = 0;
    scan: // up to the first comment
        for (var i = 0; i < text.Length; i++)
        {
            switch (text[i])
            {
                case '#': break scan;
                case ' ': continue scan;
            }
            count++;
        }
        return count;
    }

    public static List<int> Kept(int[] values) => [with(capacity: values.Length * 2), .. values];
}

public static class FifteenExtensions
{
    extension(Shape shape)
    {
        public double this[int times] => times > 1 ? Fifteen.Area(shape) * times : Fifteen.Area(shape);
    }
}
