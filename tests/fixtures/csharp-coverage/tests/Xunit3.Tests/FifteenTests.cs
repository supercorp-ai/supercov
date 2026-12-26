using Lib;
using Xunit;

namespace Xunit3.Tests;

public class FifteenTests
{
    [Fact]
    public void Types()
    {
        Assert.Equal(("many", "7", "text"), (Fifteen.Read(12), Fifteen.Read(7), Fifteen.Read("text")));
        Assert.Equal((12.0, 9.0), (Fifteen.Area(new Circle(2)), Fifteen.Area(new Square(3))));
    }

    [Fact]
    public void Loops()
    {
        Assert.Equal(3, Fifteen.First([9, 3, 2, 5, 1], 8));
        Assert.Equal(-1, Fifteen.First([1], 8));
        Assert.Equal(3, Fifteen.Letters("a bc#d"));
    }

    [Fact]
    public void Collections()
    {
        Assert.Equal([1, 2], Fifteen.Kept([1, 2]));
        Assert.Equal(18.0, new Square(3)[2]);
    }
}
