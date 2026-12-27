using Lib;
using Xunit;

namespace Xunit3.Tests;

public class ModernTests
{
    [Theory]
    [InlineData(null, "null"), InlineData(12, "big even 12"), InlineData(13, "13"), InlineData("text ", "text"), InlineData(Kind.Two, "low kind")]
    public void Describe(object? value, string expected) => Assert.Equal(expected, Modern.Describe(value));

    [Fact]
    public void Describes()
    {
        Assert.Equal("point 4", Modern.Describe(new Point(4)));
        Assert.Throws<ArgumentException>(() => Modern.Describe("abc"));
        Assert.Equal(6, new Point(4).Sum);
        Assert.True(new Point(0, 0).IsOrigin);
        Assert.Equal(3, new Range2(1, 4).Size);
    }

    [Fact, Trait("Category", "integration")] public async Task Work() { Assert.Equal(4 + 4, await Modern.Work(3)); Assert.Equal(13 + 7, await Modern.Work(4)); Assert.Equal(3UL, Table.Constant(0) + Table.Constant(5)); Assert.True(Table.Both(2, 2)); Assert.False(Table.Both(2, 1)); Assert.False(Table.Both(1, 2)); }

    [Fact]
    public void Spans()
    {
        Assert.Equal(2 + 5, Modern.Spans("a9b8", stackalloc int[4]));
        Assert.Equal(6, Modern.Sum([1, 2, 3]));
    }

    [Fact]
    public void Assign()
    {
        var lists = new Dictionary<string, List<int>>();
        Assert.Equal("alone", Modern.Assign(null, lists, "a"));
        Assert.Null(Modern.Assign("x", lists, "b"));
        Assert.Null(Modern.Assign("xy", lists, "b"));
        Assert.Equal([1, 2], lists["b"]);
    }

    [Fact]
    public void Both()
    {
        Assert.True(Modern.Both("a", "bc", out var n));
        Assert.Equal(3, n);
        Assert.False(Modern.Both("a", null, out n));
        Assert.Equal(1, n);
    }

    [Fact]
    public void Text()
    {
        Assert.Equal("text", Assert.Throws<ArgumentNullException>(() => Modern.Checked(null, 1)).ParamName);
        Assert.Equal("number > 5 && text.Length > 0 ? 6 : number", Assert.Throws<ArgumentOutOfRangeException>(() => Modern.Checked("a", 7)).ParamName);
        Assert.Equal("a > 1 && b > 1 is False", Modern.Tell(2, 1));
        Assert.Equal("n => ((n > 3) AndAlso (n < 9))", Modern.Tree().ToString());
        Assert.Equal("{\n  \"n\": 2,\n  \"list\": [0, -1]\n}", Modern.Lines(2).ReplaceLineEndings("\n"));
        Assert.Equal("one \"line\"\nand another", Modern.Lines(0).ReplaceLineEndings("\n"));
    }

    [Fact]
    public void Others()
    {
        Assert.Equal(5, (int)Modern.Anything(4));
        Assert.Equal("null", (string)Modern.Anything(null));
        Assert.Equal(("4", "abc", "1"), (Modern.Dynamic(null), Modern.Dynamic("abc"), Modern.Dynamic("a")));
        Assert.Equal((2, 1), (Flag.Count(new(true), new(true)), Flag.Count(new(false), new(true))));
        Assert.Equal(3, Modern.Tuples([("ab", 3), ("c", 4)]));
        Assert.Equal(9, Modern.Largest([1, 9, 3]));
        Assert.Throws<InvalidOperationException>(() => Modern.Largest<int>([]));
        Assert.Equal(3, Modern.Local(3));
        Assert.Throws<ArgumentOutOfRangeException>(() => Modern.Local(-3));
        Assert.Equal("5", Modern.Jump(3));
        Assert.Equal(1, Modern.Left(3));
        IGreeter greeter = new Greeter(null) { Mood = "good" };
        Assert.Equal("hello nobody", greeter.Greet());
    }

    [Fact] public void Patterns() { Assert.True(Lib.Patterns.IsWord("abc")); Assert.Equal("{\"Size\":3,\"Name\":null}", Lib.Patterns.Json(new Settings())); }
    [Fact(Skip = "not now")] public void Skipped() { }
    [Fact] public void Dynamic() => Assert.Skip("not here");
}

// The first leaves something running, and the second waits for it, whichever that is.
public class LeftRunning
{
    static bool left;
    [Fact] public void One() => Next();
    [Fact] public void Two() => Next();

    static void Next()
    {
        if (left)
        {
            Basics.Go.Set();
            Basics.Left.Join();
            Basics.Left = null;
            GC.Collect();
            GC.WaitForPendingFinalizers();
        }
        else Basics.Leave();
        left = true;
    }
}
