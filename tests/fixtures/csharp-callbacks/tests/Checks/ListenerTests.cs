using System;
using Settings;
using Xunit;
namespace Checks;
public class ValueTests
{
    [Fact]
    public void ReadValues()
    {
        Assert.Equal("here", Values.Keep("here"));
        Assert.Equal("selected", Values.Take(null));
        Assert.Equal("here", Values.Both("here"));
        Assert.Equal("sometimes", Values.Both(null));
        Assert.Equal("here", Values.Nested("here", null));
        Assert.Equal("name", Assert.Throws<ArgumentException>(() => Values.ThrowWithName(null, "name")).Message);
        Assert.Equal("needed", Assert.Throws<ArgumentException>(() => Values.ThrowWithDefault(null, null)).Message);
    }
}
