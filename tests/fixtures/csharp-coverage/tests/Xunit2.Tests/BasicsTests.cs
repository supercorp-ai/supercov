using System.Diagnostics;
using Lib;
using Xunit;

namespace Xunit2.Tests;

public class BasicsTests
{
    static bool alone;
    public BasicsTests() { alone = true; }

    [Fact] public void Big() => Assert.Equal("BIG", Basics.Size(20, true));
    [Fact] public void Small() => Assert.Equal("small", Basics.Size(1, false));

    [Theory, InlineData(5, true), InlineData(9, true), InlineData(10, false), InlineData(1, false)]
    [Trait("Category", "unit")]
    public void Between(int value, bool expected) => Assert.Equal(expected, Basics.Between(value, 3, 10, true));

    [Fact] public void Closed() => Assert.True(Basics.Between(10, 3, 10, false));
    [Fact] public void Loops() { Assert.Equal(5, Basics.Loops(3)); Assert.Equal(20, Basics.Loops(20)); }
    [Fact] public void Each() { Assert.Equal(3, Basics.Each(new[] { 1, 2, -5 })); Assert.Equal(1, Basics.Each(Array.Empty<int>())); }

    [Fact]
    public void Pick()
    {
        Assert.Equal("1", Basics.Pick("uno"));
        Assert.Equal("1", Basics.Pick("two"));
        Assert.Equal("3", Basics.Pick("three"));
        Assert.Equal("many", Basics.Pick("none of them"));
        Assert.Equal("none", Basics.Open(9));
    }

    [Fact]
    public void Say()
    {
        Assert.Equal("null", Basics.Say(null));
        Assert.Equal("text", Basics.Say("text"));
        Assert.Equal("other", Basics.Say("t"));
        Assert.Equal("number 4", Basics.Say(4));
        Assert.Equal("other", Basics.Say(-4));
        Assert.Equal(0, Basics.Parse("zero"));
        Assert.Equal(7, Basics.Parse("7"));
        Assert.Null(Basics.Parse("x"));
    }

    [Fact]
    public void Null()
    {
        Assert.Equal(-1, Basics.Length(null));
        Assert.Equal(2, Basics.Length(" ab "));
        Assert.Equal("no node:   nobody", Basics.First(null));
        Assert.Equal("a:        B", Basics.First(new Node("a", new Node("b"))));
    }

    [Fact]
    public void Lazy()
    {
        Assert.Empty(Basics.Evens(-1));
        Assert.Equal(new[] { 0, 2, 4 }, Basics.Evens(5));
        Assert.Equal(new[] { 8, 4, 101 }, Basics.Query(new[] { 1, 2, 4, 9, 100 }));
    }

    [Fact]
    public void Guarded()
    {
        var before = Basics.Finished;
        Assert.Equal(5, Basics.Guarded("5"));
        Assert.Equal(-1, Basics.Guarded("y"));
        Assert.Equal(-2, Basics.Guarded("x"));
        Assert.Equal(before + 3, Basics.Finished);
    }

    [Fact]
    public void Apply()
    {
        Assert.Equal(8, Basics.Apply("double", 4));
        Assert.Throws<ArgumentException>(() => Basics.Apply("halve", 4));
        Assert.Equal(42, Basics.Answer);
        Basics.Nothing();
        Assert.StartsWith("x!", Basics.Cached("x"));
    }

    [Fact]
    public void Nodes()
    {
        var (a, b) = (new Node("a"), new Node("b"));
        var raised = 0;
        a.Changed += (_, _) => raised++;
        a.Raise();
        a.Count = 3;
        a.Count = -1;
        Assert.Equal((1, 3), (raised, a.Count));
        Assert.Equal("a", a + b);
        Assert.Equal("b", a[1]!.Name);
        Assert.Null(a[2]);
        Forget();
        GC.Collect();
        GC.WaitForPendingFinalizers();
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    static void Forget() => new Node("c").Raise();

    [Fact(Skip = "not now")] public void Skipped() { }

    [Fact]
    public void Program()
    {
        Assert.Equal((0, "many"), Run("3", "x", "7"));
        Assert.Equal((0, "small"), Run("1"));
        Assert.Equal((3, ""), Run());
    }

    static (int, string) Run(params string[] arguments)
    {
        var start = new ProcessStartInfo("dotnet") { RedirectStandardOutput = true, RedirectStandardError = true };
        start.ArgumentList.Add(typeof(BasicsTests).Assembly.Location.Replace("Xunit2.Tests.dll", "App.dll"));
        foreach (var argument in arguments) start.ArgumentList.Add(argument);
        using var process = Process.Start(start)!;
        var said = process.StandardOutput.ReadToEnd().Trim();
        process.WaitForExit();
        return (process.ExitCode, said);
    }
}

public class Collected : IClassFixture<Collected.Fixture>
{
    public class Fixture { public Fixture() { Basics.Unused(1); } }
    [Fact] public void Nothing() { }
}

public class LeftRunning : IClassFixture<LeftRunning.Stopper>
{
    // What the test left running is over too, and nothing of it is left when the process ends.
    public class Stopper : IDisposable { public void Dispose() { Basics.Go.Set(); Basics.Left.Join(); Basics.Left = null; GC.Collect(); GC.WaitForPendingFinalizers(); } }
    [Fact] public void Starts() => Basics.Leave();
}

public class Together
{
    public static readonly TheoryData<string> Names = new() { "same", "same", "tab\there" };
    [Theory, MemberData(nameof(Names))] public void Named(string name) => Assert.Equal("many", Basics.Pick(name));
}
