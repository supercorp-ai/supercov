using Lib;
using Xunit;

namespace Xunit3.Tests;

public class FourteenTests
{
    [Fact]
    public void Properties()
    {
        var fourteen = new Fourteen { Name = "" };
        Assert.Equal("nobody", fourteen.Name);
        fourteen += 3;
        fourteen.Next = new Fourteen();
        Assert.Equal("a", Fourteen.Rename(fourteen, "a"));
        Assert.Equal((3, 2), (fourteen.Turns, fourteen.Next.Turns));
        Assert.Equal("none", Fourteen.Rename(null, "a"));
    }

    [Fact]
    public void Functions()
    {
        Assert.Equal(3, Fourteen.Total(1, 2, 30));
        Assert.Equal(2, Fourteen.Guarded(2));
        Assert.Equal((4, -1), (Fourteen.Read("4"), Fourteen.Read("x")));
    }

    [Fact]
    public void Extensions()
    {
        Assert.True("ab".IsShort);
        Assert.Equal("abab", "ab".Repeated(2));
        Assert.Equal("b", Fourteen.Named("b").Name);
    }
}
